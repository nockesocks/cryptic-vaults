//! Names and numbers the app makes: mapper names, mount folders, sizes, passphrase strength.

use std::path::{Path, PathBuf};

use crate::config;
use crate::error::OpError;
use crate::settings::Settings;

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Letters, digits and underscore stay; everything else becomes `_` (a mapper name part).
pub fn sanitize_word(name: &str) -> String {
    name.chars()
        .map(|c| if is_word(c) { c } else { '_' })
        .collect()
}

/// Like `sanitize_word`, and `.` and `-` stay too (a mount folder name).
pub fn sanitize_folder(name: &str) -> String {
    name.chars()
        .map(|c| {
            if is_word(c) || c == '.' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// A mount folder name from `text`, sanitized; `None` when nothing usable is left (empty, or only dots such as
/// `.` and `..`).
fn usable_folder_name(text: &str) -> Option<String> {
    let name = sanitize_folder(text);
    (!name.chars().all(|c| c == '.')).then_some(name)
}

/// Mapper name of a disk or partition: `cryptic-vaults_<kname>`.
pub fn mapper_name(kname: &str) -> String {
    format!("{}{}", config::MAPPER_PREFIX, sanitize_word(kname))
}

/// Mapper name of a container file: `cryptic-vaults_c_<file name without its last extension>`.
pub fn container_mapper_name(file: &str) -> String {
    let stem = Path::new(file)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    format!(
        "{}{}{}",
        config::MAPPER_PREFIX,
        config::CONTAINER_MAPPER_INFIX,
        sanitize_word(&stem)
    )
}

/// Where drives are mounted: `/media` in the Mac container, else the setting with `{user}` replaced.
pub fn mount_base(settings: &Settings, user: &str, mac_host: bool) -> PathBuf {
    if mac_host {
        return PathBuf::from(config::MOUNT_BASE_MAC);
    }
    PathBuf::from(
        settings
            .mount_base
            .replace(config::MOUNT_BASE_USER_TOKEN, user),
    )
}

/// The folder suggested for a mount: `<base>/<name>`, name = the first non-empty label, else the first 8
/// characters of the uuid, else of the kernel name; unsafe characters become `_`. A label that leaves nothing
/// usable (empty, `.`, `..`) falls through to the uuid, then the kernel name.
pub fn default_mountpoint(
    base: &Path,
    labels: &[Option<&str>],
    uuid: Option<&str>,
    kname: &str,
) -> PathBuf {
    let short = |text: &str| -> String {
        text.chars()
            .take(config::FOLDER_NAME_FALLBACK_CHARS)
            .collect()
    };
    let name = labels
        .iter()
        .flatten()
        .find(|l| !l.is_empty())
        .and_then(|l| usable_folder_name(l))
        .or_else(|| uuid.and_then(|u| usable_folder_name(&short(u))))
        .or_else(|| usable_folder_name(&short(kname)))
        .unwrap_or_else(|| config::FOLDER_NAME_LAST_RESORT.to_string());
    base.join(name)
}

/// `1.5K`, `10.0G`; bytes have no decimals; `None` is `?`.
pub fn human(n: Option<u64>) -> String {
    let Some(n) = n else { return "?".to_string() };
    let mut f = n as f64;
    for unit in ["B", "K", "M", "G", "T"] {
        if f < 1024.0 {
            return if unit == "B" {
                format!("{f:.0}B")
            } else {
                format!("{f:.1}{unit}")
            };
        }
        f /= 1024.0;
    }
    format!("{f:.1}P")
}

/// `512M`, `10G`, `1.5 GiB`, `100` (bytes): `<number>[K|M|G|T][i][B]`, any case, 1024-based.
pub fn parse_size(text: &str) -> Result<u64, OpError> {
    let bad = || OpError::new(format!("bad size: '{text}' (use e.g. 512M, 10G)"));
    let s = text.trim();
    let digits_end = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    if digits_end == 0 {
        return Err(bad());
    }
    let mut number_end = digits_end;
    if s[digits_end..].starts_with('.') {
        let fraction = s[digits_end + 1..]
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(s.len() - digits_end - 1);
        if fraction > 0 {
            number_end = digits_end + 1 + fraction;
        }
    }
    let number: f64 = s[..number_end].parse().map_err(|_| bad())?;
    let mut rest = s[number_end..].trim_start().chars().peekable();
    let multiplier: f64 = match rest.peek().map(|c| c.to_ascii_uppercase()) {
        Some('K') => 1024.0,
        Some('M') => 1024.0 * 1024.0,
        Some('G') => 1024.0 * 1024.0 * 1024.0,
        Some('T') => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        _ => 1.0,
    };
    if multiplier != 1.0 {
        rest.next();
    }
    if rest.peek().is_some_and(|c| c.eq_ignore_ascii_case(&'i')) {
        rest.next();
    }
    if rest.peek().is_some_and(|c| c.eq_ignore_ascii_case(&'b')) {
        rest.next();
    }
    if rest.next().is_some() {
        return Err(bad());
    }
    let bytes = number * multiplier;
    if !bytes.is_finite() || bytes >= u64::MAX as f64 {
        return Err(bad());
    }
    Ok(bytes as u64)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Weak,
    Fair,
    Good,
    Strong,
}

impl Verdict {
    pub fn word(self) -> &'static str {
        match self {
            Verdict::Weak => "weak",
            Verdict::Fair => "fair",
            Verdict::Good => "good",
            Verdict::Strong => "strong",
        }
    }
}

/// A rough entropy estimate: length times log2 of the character pool in use.
pub fn strength(passphrase: &str) -> (u32, Verdict) {
    let has = |f: fn(char) -> bool| passphrase.chars().any(f);
    let pool = [
        (has(|c| c.is_ascii_lowercase()), config::POOL_LOWER),
        (has(|c| c.is_ascii_uppercase()), config::POOL_UPPER),
        (has(|c| c.is_numeric()), config::POOL_DIGIT),
        (has(|c| !is_word(c)), config::POOL_OTHER),
    ]
    .iter()
    .filter(|(used, _)| *used)
    .map(|(_, n)| n)
    .sum::<u32>();
    let bits = if pool == 0 {
        0
    } else {
        (passphrase.chars().count() as f64 * f64::from(pool).log2()) as u32
    };
    let verdict = if bits < config::STRENGTH_FAIR_BITS {
        Verdict::Weak
    } else if bits < config::STRENGTH_GOOD_BITS {
        Verdict::Fair
    } else if bits < config::STRENGTH_STRONG_BITS {
        Verdict::Good
    } else {
        Verdict::Strong
    };
    (bits, verdict)
}

#[cfg(test)]
mod tests {
    use super::*;

    mod sanitize {
        use super::*;

        #[test]
        fn word_keeps_letters_digits_underscore_only() {
            // Arrange / Act / Assert
            assert_eq!(sanitize_word("sda1-a.b c/é_"), "sda1_a_b_c_é_");
        }

        #[test]
        fn folder_also_keeps_dot_and_dash() {
            // Arrange / Act / Assert
            assert_eq!(sanitize_folder("My Disk-1.0/x"), "My_Disk-1.0_x");
        }
    }

    mod mapper_name {
        use super::*;

        #[test]
        fn prefixes_and_sanitizes_the_kernel_name() {
            // Arrange / Act / Assert
            assert_eq!(mapper_name("sda1"), "cryptic-vaults_sda1");
            assert_eq!(mapper_name("nvme0n1p2"), "cryptic-vaults_nvme0n1p2");
            assert_eq!(mapper_name("dm-0"), "cryptic-vaults_dm_0");
        }
    }

    mod container_mapper_name {
        use super::*;

        #[test]
        fn uses_the_stem_of_the_file_name() {
            // Arrange / Act / Assert
            assert_eq!(
                container_mapper_name("/mnt/x/vault.luks"),
                "cryptic-vaults_c_vault"
            );
            assert_eq!(
                container_mapper_name("my vault.tar.luks"),
                "cryptic-vaults_c_my_vault_tar"
            );
        }

        #[test]
        fn file_without_extension_or_name_is_kept_or_empty() {
            // Arrange / Act / Assert
            assert_eq!(
                container_mapper_name("/a/secret"),
                "cryptic-vaults_c_secret"
            );
            assert_eq!(container_mapper_name(".hidden"), "cryptic-vaults_c__hidden");
            assert_eq!(container_mapper_name(""), "cryptic-vaults_c_");
        }
    }

    mod mount_base {
        use super::*;

        fn settings(base: &str) -> Settings {
            Settings {
                mount_base: base.to_string(),
                ..Settings::default()
            }
        }

        #[test]
        fn linux_replaces_the_user_token() {
            // Arrange
            let s = settings("/run/media/{user}");
            // Act
            let base = mount_base(&s, "ann", false);
            // Assert
            assert_eq!(base, PathBuf::from("/run/media/ann"));
        }

        #[test]
        fn mac_container_is_always_media() {
            // Arrange
            let s = settings("/run/media/{user}");
            // Act / Assert
            assert_eq!(mount_base(&s, "ann", true), PathBuf::from("/media"));
        }

        #[test]
        fn other_braces_are_left_alone() {
            // Arrange
            let s = settings("/mnt/{x}/{user}/{user}");
            // Act / Assert
            assert_eq!(
                mount_base(&s, "ann", false),
                PathBuf::from("/mnt/{x}/ann/ann")
            );
        }
    }

    mod default_mountpoint {
        use super::*;

        #[test]
        fn first_non_empty_label_wins() {
            // Arrange
            let labels = [None, Some(""), Some("My Disk"), Some("other")];
            // Act
            let p =
                default_mountpoint(Path::new("/media"), &labels, Some("uuid-1234-5678"), "sda1");
            // Assert
            assert_eq!(p, PathBuf::from("/media/My_Disk"));
        }

        #[test]
        fn no_label_uses_first_eight_of_uuid() {
            // Arrange / Act
            let p =
                default_mountpoint(Path::new("/media"), &[None], Some("1234-5678-abcd"), "sda1");
            // Assert
            assert_eq!(p, PathBuf::from("/media/1234-567"));
        }

        #[test]
        fn no_label_and_no_uuid_uses_first_eight_of_kname() {
            // Arrange / Act
            let a = default_mountpoint(Path::new("/media"), &[], None, "nvme0n1p2");
            let b = default_mountpoint(Path::new("/media"), &[], Some(""), "sdb1");
            // Assert
            assert_eq!(
                (a, b),
                (
                    PathBuf::from("/media/nvme0n1p"),
                    PathBuf::from("/media/sdb1")
                )
            );
        }

        #[test]
        fn dot_labels_fall_back_to_uuid_then_kname() {
            // Arrange / Act
            let dot = default_mountpoint(
                Path::new("/media"),
                &[Some(".")],
                Some("abcd-efgh-ij"),
                "sda1",
            );
            let dotdot = default_mountpoint(Path::new("/media"), &[Some("..")], None, "sdb2");
            let dots_everywhere =
                default_mountpoint(Path::new("/media"), &[Some("...")], Some(".."), "sdc3");
            // Assert
            assert_eq!(dot, PathBuf::from("/media/abcd-efg"));
            assert_eq!(dotdot, PathBuf::from("/media/sdb2"));
            assert_eq!(dots_everywhere, PathBuf::from("/media/sdc3"));
        }

        #[test]
        fn nothing_usable_anywhere_gives_the_last_resort_never_the_base_itself() {
            // Arrange / Act
            let p = default_mountpoint(Path::new("/media"), &[Some("..")], Some("."), "..");
            // Assert
            assert_eq!(
                p,
                PathBuf::from("/media").join(config::FOLDER_NAME_LAST_RESORT)
            );
        }

        #[test]
        fn label_cannot_climb_out_of_the_base() {
            // Arrange / Act
            let p = default_mountpoint(Path::new("/media"), &[Some("../etc")], None, "sda");
            // Assert
            assert_eq!(p, PathBuf::from("/media/.._etc"));
        }
    }

    mod human {
        use super::*;

        #[test]
        fn formats_each_unit() {
            // Arrange / Act / Assert
            assert_eq!(human(Some(0)), "0B");
            assert_eq!(human(Some(1023)), "1023B");
            assert_eq!(human(Some(1024)), "1.0K");
            assert_eq!(human(Some(1536)), "1.5K");
            assert_eq!(human(Some(10 * 1024 * 1024 * 1024)), "10.0G");
            assert_eq!(human(Some(1 << 40)), "1.0T");
        }

        #[test]
        fn petabytes_and_beyond_stay_in_p() {
            // Arrange / Act / Assert
            assert_eq!(human(Some(1 << 50)), "1.0P");
            assert_eq!(human(Some(u64::MAX)), "16384.0P");
        }

        #[test]
        fn unknown_is_a_question_mark() {
            // Arrange / Act / Assert
            assert_eq!(human(None), "?");
        }
    }

    mod parse_size {
        use super::*;

        #[test]
        fn accepts_units_cases_and_suffixes() {
            // Arrange
            let cases = [
                ("512M", 512u64 << 20),
                ("10G", 10 << 30),
                ("1k", 1024),
                ("2T", 2 << 40),
                ("100", 100),
                ("1GiB", 1 << 30),
                ("3 mb", 3 << 20),
                (" 4Ki ", 4096),
                ("5iB", 5),
            ];
            // Act / Assert
            for (text, want) in cases {
                assert_eq!(parse_size(text).ok(), Some(want), "{text}");
            }
        }

        #[test]
        fn values_beyond_sixteen_eib_are_rejected() {
            // Arrange
            let huge = format!("1{}", "0".repeat(400));
            let cases = [
                "16384P",
                "17179869184T",
                "18446744073709551616",
                "99999999999T",
                huge.as_str(),
            ];
            // Act / Assert
            for text in cases {
                assert_eq!(
                    parse_size(text).err().map(|e| e.user),
                    Some(format!("bad size: '{text}' (use e.g. 512M, 10G)")),
                    "{text}"
                );
            }
        }

        #[test]
        fn the_largest_whole_values_still_parse() {
            // Arrange / Act / Assert
            assert_eq!(parse_size("8191T").ok(), Some(8191u64 << 40));
        }

        #[test]
        fn decimals_are_allowed() {
            // Arrange / Act / Assert
            assert_eq!(parse_size("1.5G").ok(), Some(3 << 29));
            assert_eq!(parse_size("0.5K").ok(), Some(512));
        }

        #[test]
        fn rejects_garbage_with_the_python_message() {
            // Arrange
            let bad = ["", "G", "abc", "1.G", "1x", "1GG", "-5M", "1 2", "1.5.5"];
            // Act / Assert
            for text in bad {
                assert_eq!(
                    parse_size(text).err().map(|e| e.user),
                    Some(format!("bad size: '{text}' (use e.g. 512M, 10G)")),
                    "{text}"
                );
            }
        }

        #[test]
        fn huge_values_are_rejected_not_saturated() {
            // Arrange / Act
            let n = parse_size("99999999999999999999T");
            // Assert
            assert!(n.is_err());
        }
    }

    mod strength {
        use super::*;

        #[test]
        fn empty_is_zero_bits_weak() {
            // Arrange / Act / Assert
            assert_eq!(strength(""), (0, Verdict::Weak));
        }

        #[test]
        fn lowercase_only_scales_with_length() {
            // Arrange / Act
            let (bits, verdict) = strength("abcdefgh");
            // Assert: 8 * log2(26) = 37.6
            assert_eq!((bits, verdict), (37, Verdict::Weak));
        }

        #[test]
        fn mixed_pools_add_up() {
            // Arrange / Act
            let (bits, verdict) = strength("Abcdef1!");
            // Assert: pool 26+26+10+33 = 95, 8 * log2(95) = 52.5
            assert_eq!((bits, verdict), (52, Verdict::Fair));
        }

        #[test]
        fn verdict_boundaries() {
            // Arrange: digits only, pool 10, 3.3219 bits per char
            let at = |n: usize| strength(&"1".repeat(n));
            // Act / Assert
            assert_eq!(at(12).1, Verdict::Weak); // 39
            assert_eq!(at(13).1, Verdict::Fair); // 43
            assert_eq!(at(19).1, Verdict::Fair); // 63
            assert_eq!(at(20).1, Verdict::Good); // 66
            assert_eq!(at(27).1, Verdict::Good); // 89
            assert_eq!(at(28).1, Verdict::Strong); // 93
        }

        #[test]
        fn underscore_and_non_ascii_letters_use_no_pool() {
            // Arrange / Act
            let (bits, _) = strength("_é_é");
            // Assert
            assert_eq!(bits, 0);
        }
    }

    mod verdict {
        use super::*;

        #[test]
        fn words_match_the_python_app() {
            // Arrange / Act / Assert
            assert_eq!(
                [Verdict::Weak, Verdict::Fair, Verdict::Good, Verdict::Strong].map(Verdict::word),
                ["weak", "fair", "good", "strong"]
            );
        }
    }
}
