//! The caches of this host, as its kernel describes them in `sysfs`.

use std::fs;
use std::path::Path;
use std::str::FromStr;
use std::sync::LazyLock;

use kiln_units::ByteSize;

use crate::{Cache, CacheKind, CacheLevel, CacheSharing};

/// The description of the caches of the first CPU by the host kernel.
const DIRECTORY: &str = "/sys/devices/system/cpu/cpu0/cache";

/// The maximum number of levels on aarch64.
const MAXIMUM_LEVELS: u32 = 7;

/// The caches of the host, which are constant.
static OF_HOST: LazyLock<Vec<CacheLevel>> = LazyLock::new(|| read(Path::new(DIRECTORY)));

/// Returns the levels of the caches of this host, starting with the first. The list is empty if the
/// host kernel does not know their sizes, as in some VMs. The first call reads files.
#[must_use]
pub fn of_host() -> &'static [CacheLevel] {
    &OF_HOST
}

/// Reads the caches of a CPU from its directory in `sysfs`.
fn read(directory: &Path) -> Vec<CacheLevel> {
    let mut found: Vec<(u32, Cache, bool)> = Vec::new();
    for index in 0.. {
        let directory = directory.join(format!("index{index}"));
        if !directory.exists() {
            break;
        }
        // Linux ignores the properties of a level if a cache is missing.
        let Some(cache) = read_cache(&directory) else {
            return Vec::new();
        };
        found.push(cache);
    }
    let levels = (1..=MAXIMUM_LEVELS).map_while(|number| {
        let level = found.iter().filter(|(level, ..)| *level == number);
        let caches: Vec<_> = level.clone().map(|(_, cache, _)| *cache).collect();
        let is_valid = match caches.as_slice() {
            [cache] => cache.kind == CacheKind::Unified,
            [first, second] => number == 1 && first.kind != second.kind,
            _ => false,
        };
        // The guest has no CPUs with several threads, so its first level is private. Of the other
        // levels, only the last one is shared, as on x86-64.
        let is_last = found.iter().all(|(level, ..)| *level <= number);
        let is_shared = number > 1 && is_last && level.clone().any(|(.., is_shared)| *is_shared);
        let sharing = if is_shared {
            CacheSharing::AllVcpus
        } else {
            CacheSharing::Private
        };
        is_valid.then_some(CacheLevel { caches, sharing })
    });
    levels.collect()
}

/// Reads the level and the properties of a cache, and whether several CPUs share it.
fn read_cache(directory: &Path) -> Option<(u32, Cache, bool)> {
    let text = |name: &str| {
        let text = fs::read_to_string(directory.join(name)).ok()?;
        Some(text.trim().to_owned())
    };
    // For example `32768K`.
    let size = text("size")?;
    let size: u32 = size.strip_suffix('K')?.parse().ok()?;
    let line_size: u16 = parse(&text("coherency_line_size")?)?;
    let cache = Cache {
        kind: match text("type")?.as_str() {
            "Instruction" => CacheKind::Instructions,
            "Data" => CacheKind::Data,
            "Unified" => CacheKind::Unified,
            _ => return None,
        },
        size: ByteSize::from_kib(size),
        line_size: ByteSize::from_bytes(line_size.into()),
        sets: parse(&text("number_of_sets")?)?,
    };
    // For example `0-3` or `0,4`.
    let is_shared = text("shared_cpu_list")?.contains(['-', ',']);
    Some((parse(&text("level")?)?, cache, is_shared))
}

/// Parses a number. Zero means that the host kernel does not know the value.
fn parse<Number: FromStr + Default + PartialEq>(text: &str) -> Option<Number> {
    let number = text.parse().ok()?;
    (number != Number::default()).then_some(number)
}

#[cfg(test)]
mod tests {

    use kiln_test_files::TestDirectory;

    use super::*;

    /// The files of a cache: the level, the type, the size, the line size, the number of sets and
    /// the CPUs.
    type Files = [&'static str; 6];

    /// Two levels of a Neoverse N1 with a shared third level.
    const CACHES: [Files; 4] = [
        ["1", "Data", "64K", "64", "256", "0"],
        ["1", "Instruction", "64K", "64", "256", "0"],
        ["2", "Unified", "1024K", "64", "2048", "0"],
        ["3", "Unified", "32768K", "64", "32768", "0-63"],
    ];

    /// Reads caches from a directory with these files. An empty text stands for a missing file.
    fn read_from(name: &str, caches: &[Files]) -> Vec<CacheLevel> {
        let root = TestDirectory::new(name);
        for (index, files) in caches.iter().enumerate() {
            let directory = root.join(format!("index{index}"));
            fs::create_dir_all(&directory).unwrap();
            let names = [
                "level",
                "type",
                "size",
                "coherency_line_size",
                "number_of_sets",
                "shared_cpu_list",
            ];
            for (name, text) in names.iter().zip(files).filter(|(_, text)| !text.is_empty()) {
                fs::write(directory.join(name), format!("{text}\n")).unwrap();
            }
        }
        read(&root)
    }

    #[test]
    fn the_last_level_is_shared() {
        let levels = read_from("shared", &CACHES);
        let sharing: Vec<_> = levels.iter().map(|level| level.sharing).collect();
        let expected = [
            CacheSharing::Private,
            CacheSharing::Private,
            CacheSharing::AllVcpus,
        ];
        assert_eq!(sharing, expected);
        assert_eq!(
            levels[2].caches,
            [Cache {
                kind: CacheKind::Unified,
                size: ByteSize::from_mib(32),
                line_size: ByteSize::from_bytes(64),
                sets: 32768,
            }]
        );
    }

    #[test]
    fn a_first_level_that_threads_share_is_private() {
        let mut caches = [CACHES[0], CACHES[1]];
        for files in &mut caches {
            files[5] = "0-1";
        }
        let levels = read_from("threads", &caches);
        assert_eq!(levels.len(), 1);
        assert_eq!(levels[0].sharing, CacheSharing::Private);
    }

    #[test]
    fn an_incomplete_description_is_ignored() {
        let mut without_size = CACHES;
        without_size[0][2] = "";
        assert_eq!(read_from("no-size", &without_size), []);
        let mut unknown_sets = CACHES;
        unknown_sets[3][4] = "0";
        assert_eq!(read_from("no-sets", &unknown_sets), []);
        assert_eq!(read(Path::new("/nonexistent")), []);
    }

    #[test]
    fn levels_after_a_gap_are_ignored() {
        let caches = [CACHES[0], CACHES[1], CACHES[3]];
        let levels = read_from("gap", &caches);
        assert_eq!(levels.len(), 1);
        assert_eq!(levels[0].caches.len(), 2);
    }
}
