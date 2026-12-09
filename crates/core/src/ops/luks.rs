//! cryptsetup: unlock, create, lock, change the passphrase, set the label.
//! A passphrase travels on stdin or on file descriptor 3, never in an argument or a log line.

use crate::config;
use crate::ctx::Ctx;
use crate::error::{OpError, TaskError};
use crate::runner::Cmd;
use crate::secret::Secret;

use super::secret_input;

/// Unlocks `path` as `/dev/mapper/<name>`. A rejected passphrase (exit 2) is `WrongPassphrase`.
pub fn open(ctx: &Ctx, path: &str, pw: &Secret, name: &str) -> Result<String, TaskError> {
    let out = ctx.run(
        Cmd::new(&[
            config::CRYPTSETUP,
            "open",
            "--type",
            "luks",
            "--key-file=-",
            path,
            name,
        ])
        .stdin(secret_input(pw))
        .deadline(config::LUKS_DEADLINE)
        .check(false),
    )?;
    if out.code == config::EXIT_WRONG_PASSPHRASE {
        return Err(TaskError::WrongPassphrase("wrong passphrase".into()));
    }
    if out.code != 0 {
        return Err(OpError::new(format!("cryptsetup open failed (exit {})", out.code)).into());
    }
    ctx.ok(&format!(
        "unlocked {path} → {}/{name}",
        config::DEV_MAPPER_DIR
    ));
    Ok(format!("{}/{name}", config::DEV_MAPPER_DIR))
}

/// Makes `path` a LUKS2 volume (argon2id key derivation, so it takes a few seconds).
pub fn format(ctx: &Ctx, path: &str, pw: &Secret, label: &str) -> Result<(), OpError> {
    let mut argv: Vec<&str> = vec![config::CRYPTSETUP];
    argv.extend(config::LUKS_FORMAT_ARGS);
    if !label.is_empty() {
        argv.extend(["--label", label]);
    }
    argv.push(path);
    ctx.info("deriving key with argon2id — this takes a few seconds…");
    ctx.run(
        Cmd::new(&argv)
            .stdin(secret_input(pw))
            .deadline(config::LUKS_DEADLINE),
    )?;
    Ok(())
}

/// Locks the mapping `name`.
pub fn close(ctx: &Ctx, name: &str) -> Result<(), OpError> {
    ctx.run(Cmd::new(&[config::CRYPTSETUP, "close", name]))?;
    Ok(())
}

/// Replaces the passphrase: the current one on stdin, the new one on file descriptor 3.
pub fn change_key(ctx: &Ctx, path: &str, current: &Secret, new: &Secret) -> Result<(), TaskError> {
    let fd_path = format!("/dev/fd/{}", config::EXTRA_FD);
    let out = ctx.run(
        Cmd::new(&[
            config::CRYPTSETUP,
            "luksChangeKey",
            "--key-file=-",
            path,
            &fd_path,
        ])
        .stdin(secret_input(current))
        .extra_fd(Secret::new(new.as_bytes().to_vec()))
        .deadline(config::LUKS_DEADLINE)
        .check(false),
    )?;
    if out.code == config::EXIT_WRONG_PASSPHRASE {
        return Err(TaskError::WrongPassphrase(
            "current passphrase is wrong".into(),
        ));
    }
    if out.code != 0 {
        return Err(OpError::new("changing the passphrase failed").into());
    }
    ctx.ok("passphrase changed");
    Ok(())
}

/// Sets the LUKS label of `path`.
pub fn set_label(ctx: &Ctx, path: &str, label: &str) -> Result<(), OpError> {
    ctx.run(Cmd::new(&[
        config::CRYPTSETUP,
        "config",
        "--label",
        label,
        path,
    ]))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::testkit::Rig;
    use super::*;
    use crate::runner::{FakeRunner, Output};
    use crate::sys::FakeSys;

    const PW: &str = "correct horse battery";

    fn pw(text: &str) -> Secret {
        Secret::from_string(text.to_string())
    }

    fn no_secret_anywhere(rig: &Rig, secrets: &[&str]) -> bool {
        let argv_or_log = rig.commands().join("\n") + &rig.logs().join("\n");
        secrets.iter().all(|s| !argv_or_log.contains(s))
    }

    mod open {
        use super::*;

        #[test]
        fn success_runs_the_exact_argv_with_the_passphrase_on_stdin() {
            // Arrange
            let rig = Rig::new(FakeRunner::new(), FakeSys::new());
            // Act
            let mapper = open(&rig.ctx(), "/dev/sdb1", &pw(PW), "cryptic-vaults_sdb1");
            // Assert
            assert_eq!(
                mapper.ok().as_deref(),
                Some("/dev/mapper/cryptic-vaults_sdb1")
            );
            let calls = rig.runner.calls();
            assert_eq!(
                calls[0].argv,
                [
                    "cryptsetup",
                    "open",
                    "--type",
                    "luks",
                    "--key-file=-",
                    "/dev/sdb1",
                    "cryptic-vaults_sdb1"
                ]
            );
            assert!(calls[0].stdin_is(PW.as_bytes()) && !calls[0].had_extra_fd());
            assert!(!calls[0].check);
            assert_eq!(
                rig.logs().last().map(String::as_str),
                Some("unlocked /dev/sdb1 → /dev/mapper/cryptic-vaults_sdb1")
            );
            assert!(no_secret_anywhere(&rig, &[PW]));
        }

        #[test]
        fn exit_2_is_a_wrong_passphrase() {
            // Arrange
            let runner =
                FakeRunner::new().always(&["cryptsetup"], Output::fail(2, "No key available\n"));
            let rig = Rig::new(runner, FakeSys::new());
            // Act
            let res = open(&rig.ctx(), "/dev/sdb1", &pw("nope"), "m");
            // Assert
            assert_eq!(
                res.err(),
                Some(TaskError::WrongPassphrase("wrong passphrase".into()))
            );
            assert!(rig.logs().contains(&"No key available".to_string()));
        }

        #[test]
        fn other_exit_codes_are_an_error_with_the_code() {
            // Arrange
            let runner = FakeRunner::new().always(&["cryptsetup"], Output::fail(4, "device busy"));
            let rig = Rig::new(runner, FakeSys::new());
            // Act
            let res = open(&rig.ctx(), "/dev/sdb1", &pw(PW), "m");
            // Assert
            assert_eq!(
                res.err(),
                Some(TaskError::Op(OpError::new(
                    "cryptsetup open failed (exit 4)"
                )))
            );
        }
    }

    mod format {
        use super::*;

        #[test]
        fn with_label_logs_the_argon2id_line_then_runs_the_exact_argv() {
            // Arrange
            let rig = Rig::new(FakeRunner::new(), FakeSys::new());
            // Act
            let res = format(&rig.ctx(), "/dev/sdb1", &pw(PW), "secure");
            // Assert
            assert!(res.is_ok());
            assert_eq!(
                rig.commands(),
                ["cryptsetup luksFormat --type luks2 --batch-mode --key-file=- --cipher aes-xts-plain64 --key-size 512 --pbkdf argon2id --hash sha512 --label secure /dev/sdb1"]
            );
            assert_eq!(
                rig.logs()[0],
                "deriving key with argon2id — this takes a few seconds…"
            );
            assert!(rig.runner.calls()[0].stdin_is(PW.as_bytes()));
            assert!(no_secret_anywhere(&rig, &[PW]));
        }

        #[test]
        fn empty_label_leaves_out_the_label_flag() {
            // Arrange
            let rig = Rig::new(FakeRunner::new(), FakeSys::new());
            // Act
            let res = format(&rig.ctx(), "/dev/sdb1", &pw(PW), "");
            // Assert
            assert!(res.is_ok());
            assert!(!rig.commands()[0].contains("--label"));
            assert!(rig.commands()[0].ends_with("--hash sha512 /dev/sdb1"));
        }

        #[test]
        fn failure_is_the_python_error() {
            // Arrange
            let runner = FakeRunner::new().always(&["cryptsetup"], Output::fail(1, "boom"));
            let rig = Rig::new(runner, FakeSys::new());
            // Act
            let res = format(&rig.ctx(), "/dev/sdb1", &pw(PW), "x");
            // Assert
            assert_eq!(
                res.err().map(|e| e.user),
                Some("cryptsetup failed (exit 1)".to_string())
            );
        }
    }

    mod close {
        use super::*;

        #[test]
        fn runs_cryptsetup_close_checked() {
            // Arrange
            let rig = Rig::new(FakeRunner::new(), FakeSys::new());
            // Act
            let res = close(&rig.ctx(), "cryptic-vaults_sdb1");
            // Assert
            assert!(res.is_ok());
            assert_eq!(rig.commands(), ["cryptsetup close cryptic-vaults_sdb1"]);
            assert!(rig.runner.calls()[0].check);
        }

        #[test]
        fn failure_is_an_error() {
            // Arrange
            let runner = FakeRunner::new().always(&["cryptsetup"], Output::fail(5, "busy"));
            let rig = Rig::new(runner, FakeSys::new());
            // Act
            let res = close(&rig.ctx(), "m");
            // Assert
            assert_eq!(
                res.err().map(|e| e.user),
                Some("cryptsetup failed (exit 5)".to_string())
            );
        }
    }

    mod change_key {
        use super::*;

        #[test]
        fn current_on_stdin_and_new_on_fd_3_never_in_argv_or_log() {
            // Arrange
            let rig = Rig::new(FakeRunner::new(), FakeSys::new());
            // Act
            let res = change_key(&rig.ctx(), "/dev/sdb1", &pw("old-pass"), &pw("new-pass"));
            // Assert
            assert!(res.is_ok());
            let call = &rig.runner.calls()[0];
            assert_eq!(
                call.argv,
                [
                    "cryptsetup",
                    "luksChangeKey",
                    "--key-file=-",
                    "/dev/sdb1",
                    "/dev/fd/3"
                ]
            );
            assert!(call.stdin_is(b"old-pass") && call.extra_fd_is(b"new-pass"));
            assert_eq!(
                rig.logs().last().map(String::as_str),
                Some("passphrase changed")
            );
            assert!(no_secret_anywhere(&rig, &["old-pass", "new-pass"]));
        }

        #[test]
        fn exit_2_says_the_current_passphrase_is_wrong() {
            // Arrange
            let runner = FakeRunner::new().always(&["cryptsetup"], Output::fail(2, ""));
            let rig = Rig::new(runner, FakeSys::new());
            // Act
            let res = change_key(&rig.ctx(), "/dev/sdb1", &pw("a"), &pw("b"));
            // Assert
            assert_eq!(
                res.err(),
                Some(TaskError::WrongPassphrase(
                    "current passphrase is wrong".into()
                ))
            );
        }

        #[test]
        fn other_failure_says_changing_failed() {
            // Arrange
            let runner = FakeRunner::new().always(&["cryptsetup"], Output::fail(1, ""));
            let rig = Rig::new(runner, FakeSys::new());
            // Act
            let res = change_key(&rig.ctx(), "/dev/sdb1", &pw("a"), &pw("b"));
            // Assert
            assert_eq!(
                res.err(),
                Some(TaskError::Op(OpError::new(
                    "changing the passphrase failed"
                )))
            );
        }
    }

    mod set_label {
        use super::*;

        #[test]
        fn runs_cryptsetup_config_label() {
            // Arrange
            let rig = Rig::new(FakeRunner::new(), FakeSys::new());
            // Act
            let res = set_label(&rig.ctx(), "/dev/sdb1", "my vault");
            // Assert
            assert!(res.is_ok());
            assert_eq!(
                rig.runner.argvs()[0],
                ["cryptsetup", "config", "--label", "my vault", "/dev/sdb1"]
            );
        }

        #[test]
        fn failure_is_an_error() {
            // Arrange
            let runner = FakeRunner::new().always(&["cryptsetup"], Output::fail(1, "x"));
            let rig = Rig::new(runner, FakeSys::new());
            // Act
            let res = set_label(&rig.ctx(), "/dev/sdb1", "l");
            // Assert
            assert!(res.is_err());
        }
    }
}
