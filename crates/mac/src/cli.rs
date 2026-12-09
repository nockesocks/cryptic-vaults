//! The command line: `cryptic-vaults [--root-share]`, plus `--build` (the installer only) and `--help`.

use crate::config;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cli {
    /// Build the image once so the first run starts quickly; install.sh only.
    Build,
    Help,
    Run {
        root_share: bool,
    },
    Unknown,
}

pub fn parse(args: &[String]) -> Cli {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["--build"] => Cli::Build,
        ["--help"] => Cli::Help,
        [] => Cli::Run { root_share: false },
        ["--root-share"] => Cli::Run { root_share: true },
        _ => Cli::Unknown,
    }
}

pub const HELP: &str = r#"NAME
  cryptic-vaults - unlock, mount and encrypt LUKS2 drives on a Mac
  Author: nocke

USAGE
  cryptic-vaults [--root-share]

ARGS:

  --root-share     the Mac can read and change every file on a mounted
                   drive, including files only root can read
  --help           shows this menu

EXAMPLES:

  no flags

  Manage your drives. Asks for your sudo password, boots the VM, and
  shows unlocked drives in your mount folder.

  cryptic-vaults

  --root-share

  Reach a file that even sudo can't open from the Mac, such as a backup
  made with sudo on Linux. Anything running as you can then read and
  change every file on a mounted drive, so use it only when needed.

  cryptic-vaults --root-share

  The full guide is in the app: press s, then View Help.
  To update, run the install command again:

  curl -fsSL https://raw.githubusercontent.com/nockesocks/\
cryptic-vaults/main/install.sh | sh"#;

/// The line for an option that is none of the above.
pub fn unknown_option() -> &'static str {
    config::MSG_UNKNOWN_OPTION
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|a| a.to_string()).collect()
    }

    mod parse {
        use super::*;

        #[test]
        fn the_four_valid_forms() {
            // Arrange / Act / Assert
            assert_eq!(parse(&args(&[])), Cli::Run { root_share: false });
            assert_eq!(
                parse(&args(&["--root-share"])),
                Cli::Run { root_share: true }
            );
            assert_eq!(parse(&args(&["--build"])), Cli::Build);
            assert_eq!(parse(&args(&["--help"])), Cli::Help);
        }

        #[test]
        fn anything_else_is_unknown() {
            // Arrange / Act / Assert
            for bad in [
                &["-h"][..],
                &["--build", "--help"],
                &["--root-share", "x"],
                &["build"],
                &[""],
            ] {
                assert_eq!(parse(&args(bad)), Cli::Unknown, "{bad:?}");
            }
        }
    }

    mod help {
        use super::*;

        #[test]
        fn text_matches_the_python_wrapper() {
            // Arrange / Act / Assert
            assert!(HELP.starts_with("NAME\n  cryptic-vaults - unlock, mount and encrypt LUKS2 drives on a Mac\n  Author: nocke\n"));
            assert!(HELP.contains("  --root-share     the Mac can read and change every file on a mounted\n                   drive, including files only root can read\n"));
            assert!(HELP.ends_with("nockesocks/\\\ncryptic-vaults/main/install.sh | sh"));
            assert_eq!(
                unknown_option(),
                "cryptic-vaults: unknown option; see cryptic-vaults --help"
            );
        }
    }
}
