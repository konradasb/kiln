//! What an engineer asks before trying Kiln. Each answer names the statements of the documentation
//! on which it depends, and the build fails if the documentation no longer contains them.

import { SNAPSHOT_PAUSE } from "../../benchmarks/metric-names.ts";
import { type HostResults, RUNS, type Vmm } from "../../benchmarks/results.ts";
import { duration } from "../../benchmarks/rounding.ts";
import { html, type Markup } from "../../html.ts";
import { readRepositoryFile } from "../../repository.ts";

/** A question with its answer. */
interface Question {
  /** The end of its address. */
  id: string;
  question: string;
  answer: Markup;
  /** The documents that prove the answer, each with a statement from it. */
  evidence: readonly (readonly [document: string, statement: string])[];
}

function questions(pause: (vmm: Vmm) => string): readonly Question[] {
  return [
    {
      id: "difference",
      question: "How does Kiln differ from Firecracker and Cloud Hypervisor?",
      answer: html`<p>Only Kiln forks a running VM. Its snapshots pause the guest for the shortest time: ${pause("kiln")}, against ${pause("firecracker")} with Firecracker and ${pause("cloud-hypervisor")} with Cloud Hypervisor. Cloud Hypervisor is ahead elsewhere: it boots Windows, which Kiln does not yet.</p><p><a href="docs/features/">Feature comparison</a></p>`,
      evidence: [
        ["docs/FEATURES.md", "| In-memory live fork of a running VM | no | no | works |"],
        ["docs/FEATURES.md", "| Windows guests | no | yes | planned"],
        ["docs/BENCHMARKS.md", "It also pauses the guest for the shortest time during a snapshot"],
      ],
    },
    {
      id: "production",
      question: "Is Kiln ready for production?",
      answer: html`<p>Not yet. Nobody outside the project has reviewed its security, and the long-term tests are not finished.</p><p><a href="docs/versions-and-support/">Versions and support</a></p>`,
      evidence: [
        ["README.md", "no external security review"],
        [
          "docs/roadmap.md",
          "A test of 72 hours that creates, forks, saves, restores and migrates VMs",
        ],
      ],
    },
    {
      id: "isolation",
      question: "What separates a guest from its host?",
      answer: html`<p>The guest runs on the processor through KVM, so it shares both with the host. Around it is one process for each VM. Each kind of thread has a system call filter and Landlock rules, which no switch disables. <code>kiln jail</code> adds a user, a root directory and a network for this VM only, and removes all privileges. Without a jail, a guest that takes over the process can still connect to Unix sockets of the host, if the VM has certain devices. A bug in KVM or in the processor remains a risk that Kiln cannot remove.</p><p><a href="docs/threat-model/">Threat model</a>, <a href="docs/jail/">Jail</a></p>`,
      evidence: [
        ["docs/threat-model.md", "No switch disables these restrictions."],
        [
          "docs/threat-model.md",
          "The process can connect to every socket at a path that its user can access",
        ],
        [
          "docs/threat-model.md",
          "A guest that escapes KVM is in the host kernel, and nothing described here stops it.",
        ],
        ["docs/jail.md", "the VM process itself has no privileges"],
      ],
    },
    {
      id: "fork-state",
      question: "What happens to secrets, random numbers and connections in a fork?",
      answer: html`<p>Each clone has every key, token and session that was in the memory of the parent. Linux reseeds its random number generator, but a key that a program generated before the fork is the same in every clone. The network connections of a clone are broken, and those of the parent persist. Give secrets to a clone after the fork, and never fork the VM of one tenant for another.</p><p><a href="docs/forks/#shared-and-separate-state">Shared and separate state</a>, <a href="docs/threat-model/#a-family-of-forks-is-one-tenant">Threat model</a></p>`,
      evidence: [
        ["docs/threat-model.md", "generated before the fork is the same in every clone."],
        ["docs/threat-model.md", "Give secrets to each clone after the fork."],
        ["docs/forks.md", "| Network connections | Broken. Those of the parent persist |"],
      ],
    },
    {
      id: "hosts",
      question: "Does it run in a cloud VM, or on a Mac?",
      answer: html`<p>In a cloud VM, yes, if the provider allows nested virtualization. Otherwise, choose a bare-metal instance. The host needs Linux with KVM, on an Intel, AMD or 64-bit Arm processor. On a Mac with Apple silicon and macOS 26, Kiln runs Linux guests through Hypervisor.framework, with <a href="docs/macos/#missing-features">fewer features</a>. <code>kiln doctor</code> lists what is missing on a host.</p><p><a href="docs/versions-and-support/#hosts-and-guests">Hosts and guests</a>, <a href="docs/macos/">VMs on a Mac</a></p>`,
      evidence: [
        ["docs/errors.md", "choose a bare-metal instance or one that allows nested virtualization"],
        ["docs/versions-and-support.md", "x86-64 with Intel and AMD processors, and aarch64."],
        [
          "docs/operations.md",
          "`kiln doctor` checks the host, and says how to fix what is missing.",
        ],
        [
          "docs/FEATURES.md",
          "macOS on Apple Silicon as the host](macos.md) | no (#2845) | no | works |",
        ],
        ["docs/macos.md", "macOS 26 or later."],
        ["docs/macos.md", "## Missing features"],
      ],
    },
    {
      id: "images",
      question: "Which guests can I boot, and can I use container images?",
      answer: html`<p>Linux, with your own kernel or that of a common distribution, such as Debian, Ubuntu, Fedora or Alpine. A disk is a raw file, a qcow2, VHD, VHDX or VMDK image, or a block device. <code>kiln run alpine</code> starts a VM from a container image of Docker Hub or another registry, without Docker. For a complete distribution, the cookbook builds a disk image from a Dockerfile.</p><p><a href="docs/container-images/">Container images</a>, <a href="docs/guest-distributions/">Guest distributions</a>, <a href="docs/cookbook/#build-a-guest-image">Build a guest image</a></p>`,
      evidence: [
        [
          "docs/concepts.md",
          "A disk image is a raw file, a qcow2, VHD, VHDX or VMDK image, or a block device.",
        ],
        [
          "docs/guest-distributions.md",
          "Kiln boots the kernels of common Linux distributions without changes.",
        ],
        [
          "docs/oci-images.md",
          "Kiln starts a VM from an OCI image, such as those on Docker Hub, without Docker and without root.",
        ],
        ["docs/cookbook.md", "This example uses Docker and `mke2fs`"],
      ],
    },
    {
      id: "benchmarks",
      question: "How fair are the benchmarks?",
      answer: html`<p>They ran on bare-metal servers of AWS, with the same guest for each VMM and ${RUNS} interleaved runs. A VMM counts as ahead only if the 95% intervals do not overlap. Kiln is not ahead everywhere: Cloud Hypervisor has the fastest <code>create</code> call on AMD and Graviton3, and without vhost-net, Firecracker has more TCP throughput on Intel and AMD. The repository has all samples, and <code>cargo xtask bench</code> repeats the measurements.</p><p><a href="docs/benchmarks/#method">Method</a>, <a href="docs/benchmarks/">all results</a></p>`,
      evidence: [
        ["docs/BENCHMARKS.md", `Each VMM gets ${RUNS} runs, interleaved`],
        ["docs/BENCHMARKS.md", "The best result is bold only if the intervals do not overlap."],
        [
          "docs/BENCHMARKS.md",
          "**Cloud Hypervisor has the fastest `create` call on AMD and Graviton3**",
        ],
        [
          "docs/BENCHMARKS.md",
          "**Firecracker is ahead in some network metrics on Intel and AMD.**",
        ],
      ],
    },
    {
      id: "root",
      question: "Does Kiln need root?",
      answer: html`<p>Not to run, snapshot or fork a VM. The user needs access to <code>/dev/kvm</code>. A network through passt, with published ports, needs no privileges either. Root is necessary for a network that Kiln creates itself, and for <code>kiln jail</code>, which then gives up all privileges.</p><p><a href="docs/networks/">Networks</a>, <a href="docs/jail/">Jail</a></p>`,
      evidence: [
        ["README.md", "Nothing here needs root"],
        [
          "docs/networks.md",
          "| `user` | [Userspace networking](#userspace-networking) with passt | none |",
        ],
        ["docs/networks.md", "| `CAP_NET_ADMIN` and `CAP_SYS_ADMIN` |"],
        ["docs/jail.md", "It needs root to set up the jail"],
      ],
    },
  ];
}

/** Renders the section. */
export function renderQuestions(results: HostResults): Markup {
  const pause = (vmm: Vmm): string => {
    const result = results.metric(SNAPSHOT_PAUSE).results.find((each) => each.vmm === vmm);
    if (result === undefined) throw new Error(`${vmm} has no pause for a snapshot`);
    return duration(result.estimate.median);
  };
  const all = questions(pause);
  for (const { evidence } of all)
    for (const [document, statement] of evidence) check(document, statement);
  return html`<section class="questions" aria-labelledby="questions">
<h2 id="questions">Frequently asked questions</h2>
<div>${all.map(
    ({ id, question, answer }) =>
      html`<details open><summary><h3>${question}</h3></summary><div class="answer" id="${id}">${answer}<a class="permalink" href="#${id}" aria-label="Link to this answer">#</a></div></details>`,
  )}</div>
</section>`;
}

/** Fails if a document no longer contains a statement. */
function check(document: string, statement: string): void {
  if (!readRepositoryFile(document).replace(/\s+/g, " ").includes(statement)) {
    throw new Error(
      `An answer on the main page depends on a statement that ${document} no longer contains: ${statement}`,
    );
  }
}
