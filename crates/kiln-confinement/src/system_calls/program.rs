//! Compilation of rules into a filter program.
//!
//! Linux runs a filter in classic BPF. When a thread installs one, Linux also executes it once for
//! each system call number, to find the calls that are always allowed. A list of comparisons makes
//! this slow: a number at the end of the list, and each forbidden number, passes all of them. The
//! program is therefore a binary search in the ranges of numbers with the same decision. The guest
//! runs only after every thread of the VM has installed its filter, so the length matters.
//!
//! A program can only jump forward, so the code of a decision follows the comparisons that lead to
//! it.

use std::collections::BTreeMap;

use libc::c_long;
use seccompiler::{BpfProgram, sock_filter};

use super::{Argument, Condition, Rules};
use crate::ConfinementError;

/// The architecture of the system calls, `AUDIT_ARCH_X86_64`. A 32-bit call has another one.
#[cfg(target_arch = "x86_64")]
const ARCHITECTURE: u32 = 0xc000_003e;

/// The architecture of the system calls, `AUDIT_ARCH_AARCH64`.
#[cfg(target_arch = "aarch64")]
const ARCHITECTURE: u32 = 0xc000_00b7;

/// `BPF_LD | BPF_W | BPF_ABS`: loads a word of the description of the call, `struct seccomp_data`.
const LOAD: u16 = 0x20;

/// `BPF_JMP | BPF_JA`: jumps always.
const JUMP: u16 = 0x05;

/// `BPF_JMP | BPF_JEQ | BPF_K`: compares the loaded word with a value.
const IS_EQUAL: u16 = 0x15;

/// `BPF_JMP | BPF_JGE | BPF_K`: checks whether the loaded word is at least this value.
const IS_AT_LEAST: u16 = 0x35;

/// `BPF_JMP | BPF_JSET | BPF_K`: checks whether the loaded word has one of these bits.
const HAS_ANY_BIT: u16 = 0x45;

/// `BPF_RET | BPF_K`: ends the program with a decision.
const RETURN: u16 = 0x06;

/// The offset of the number of the call.
const NUMBER: u32 = 0;

/// The offset of the architecture.
const ARCHITECTURE_OF_CALL: u32 = 4;

/// The offset of the first argument. Each argument has 8 bytes, with the lower half first.
const ARGUMENTS: u32 = 16;

/// The decision for a range of system call numbers.
#[derive(Clone, Copy, Debug)]
enum Decision<'rules> {
    /// The process is killed.
    Kill,
    /// The call is passed to another process.
    Trap,
    /// The call is allowed.
    Allow,
    /// The call is allowed if one of these conditions is true.
    AllowIf(&'rules [Condition]),
}

/// Consecutive system call numbers with the same decision, up to the start of the next range.
#[derive(Clone, Copy, Debug)]
struct Numbers<'rules> {
    /// The first number.
    start: u32,
    /// The decision.
    decision: Decision<'rules>,
}

/// Returns the program for these rules. A forbidden call kills the process. The call with the number
/// `trapped` is passed to another process.
///
/// # Errors
///
/// Fails if a rule has too many values for a jump over them.
pub(super) fn compile(
    rules: &Rules,
    trapped: Option<c_long>,
) -> Result<BpfProgram, ConfinementError> {
    let mut program = vec![
        statement(LOAD, ARCHITECTURE_OF_CALL),
        jump_if(IS_EQUAL, ARCHITECTURE, 1, 0),
        statement(RETURN, libc::SECCOMP_RET_KILL_PROCESS),
        statement(LOAD, NUMBER),
    ];
    program.extend(search(&ranges(rules, trapped))?);
    Ok(program)
}

/// Returns the ranges of all numbers, in ascending order.
fn ranges(rules: &Rules, trapped: Option<c_long>) -> Vec<Numbers<'_>> {
    let mut decisions: BTreeMap<_, _> = rules
        .iter()
        .map(|(number, conditions)| {
            let decision = if conditions.is_empty() {
                Decision::Allow
            } else {
                Decision::AllowIf(conditions)
            };
            (*number, decision)
        })
        .collect();
    decisions.extend(trapped.map(|number| (number, Decision::Trap)));
    let mut ranges = vec![Numbers {
        start: 0,
        decision: Decision::Kill,
    }];
    for (number, decision) in decisions {
        // The numbers of all system calls are positive and small.
        let Ok(number) = u32::try_from(number) else {
            continue;
        };
        ranges.push(Numbers {
            start: number,
            decision,
        });
        ranges.extend(number.checked_add(1).map(|start| Numbers {
            start,
            decision: Decision::Kill,
        }));
    }
    // The later one of two ranges with the same start is valid.
    ranges.dedup_by(|later, earlier| {
        let is_replaced = later.start == earlier.start;
        if is_replaced {
            *earlier = *later;
        }
        is_replaced
    });
    ranges.dedup_by(|later, earlier| {
        matches!(
            (later.decision, earlier.decision),
            (Decision::Allow, Decision::Allow) | (Decision::Kill, Decision::Kill)
        )
    });
    ranges
}

/// Returns the code that finds the range of the loaded number, and decides.
fn search(ranges: &[Numbers<'_>]) -> Result<BpfProgram, ConfinementError> {
    let (lower, upper) = ranges.split_at(ranges.len().div_euclid(2));
    let (Some(middle), false) = (upper.first(), lower.is_empty()) else {
        let decision = upper.first().map_or(Decision::Kill, |only| only.decision);
        return decide(decision);
    };
    let (below, above) = (search(lower)?, search(upper)?);
    let mut code = match u8::try_from(below.len()) {
        Ok(distance) => vec![jump_if(IS_AT_LEAST, middle.start, distance, 0)],
        // The distance of a conditional jump has only 8 bits.
        Err(_) => vec![
            jump_if(IS_AT_LEAST, middle.start, 0, 1),
            statement(JUMP, distance_over(&below)?),
        ],
    };
    code.extend(below);
    code.extend(above);
    Ok(code)
}

/// Returns the code of a decision.
fn decide(decision: Decision<'_>) -> Result<BpfProgram, ConfinementError> {
    let conditions = match decision {
        Decision::Kill => return Ok(vec![statement(RETURN, libc::SECCOMP_RET_KILL_PROCESS)]),
        Decision::Trap => return Ok(vec![statement(RETURN, libc::SECCOMP_RET_USER_NOTIF)]),
        Decision::Allow => return Ok(vec![statement(RETURN, libc::SECCOMP_RET_ALLOW)]),
        Decision::AllowIf(conditions) => conditions,
    };
    // The code is built from its end, because each jump needs the distance to the end.
    let mut reversed = vec![
        statement(RETURN, libc::SECCOMP_RET_ALLOW),
        statement(RETURN, libc::SECCOMP_RET_KILL_PROCESS),
    ];
    for condition in conditions.iter().rev() {
        let argument = match condition {
            Condition::IsOneOf(argument, values) => {
                for value in values.iter().rev() {
                    let to_allow = short_distance_over(&reversed)?;
                    reversed.push(jump_if(IS_EQUAL, *value, to_allow, 0));
                }
                *argument
            }
            Condition::HasNoneOf(argument, bits) => {
                let to_allow = short_distance_over(&reversed)?;
                reversed.push(jump_if(HAS_ANY_BIT, *bits, 0, to_allow));
                *argument
            }
            Condition::AreAll(values) => {
                let start = reversed.len();
                let mut pairs = values.iter().rev();
                let Some((mut argument, value)) = pairs.next().copied() else {
                    continue;
                };
                let to_allow = short_distance_over(&reversed)?;
                reversed.push(jump_if(IS_EQUAL, value, to_allow, 0));
                for (previous, value) in pairs {
                    reversed.push(load_argument(argument));
                    // Skips the checks of the other arguments.
                    let others = u8::try_from(reversed.len().saturating_sub(start));
                    let others = others.map_err(|_| ConfinementError::TooLong)?;
                    reversed.push(jump_if(IS_EQUAL, *value, 0, others));
                    argument = *previous;
                }
                argument
            }
        };
        reversed.push(load_argument(argument));
    }
    reversed.reverse();
    Ok(reversed)
}

/// Returns an instruction that loads the lower half of an argument.
fn load_argument(argument: Argument) -> sock_filter {
    let offset = argument.position().saturating_mul(8);
    statement(LOAD, ARGUMENTS.saturating_add(offset))
}

/// Returns the distance of a jump from the instruction before this reversed code to its last
/// instruction.
fn short_distance_over(reversed: &[sock_filter]) -> Result<u8, ConfinementError> {
    let distance = reversed.len().saturating_sub(1);
    u8::try_from(distance).map_err(|_| ConfinementError::TooLong)
}

/// Returns the distance of a jump over this code.
fn distance_over(code: &[sock_filter]) -> Result<u32, ConfinementError> {
    u32::try_from(code.len()).map_err(|_| ConfinementError::TooLong)
}

/// Returns an instruction without a condition.
fn statement(code: u16, value: u32) -> sock_filter {
    jump_if(code, value, 0, 0)
}

/// Returns an instruction that skips a number of instructions, depending on a condition.
fn jump_if(code: u16, value: u32, if_true: u8, if_false: u8) -> sock_filter {
    sock_filter {
        code,
        jt: if_true,
        jf: if_false,
        k: value,
    }
}

#[cfg(test)]
mod tests;
