//! The five scenarios. Each prints PASS or FAIL lines; `run_all` returns the number of FAILs.

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use cryptic_vaults_core::ops::fs::available_fs;
use cryptic_vaults_core::ops::wipe::WipeMode;
use cryptic_vaults_core::secret::Secret;
use cryptic_vaults_core::sys::RealSys;
use cryptic_vaults_core::tasks::{
    task_attach, task_container, task_edit, task_encrypt, task_format, task_mount, task_umount,
    task_wipe, AttachArgs, ContainerArgs, EditArgs, EditChanges, EncryptArgs, FormatArgs,
    FsLabelChange, MountArgs, PassphraseChange, UmountArgs, WipeArgs,
};

use crate::harness::{Harness, UID};

const PW1: &str = "itest-passphrase-one";
const PW2: &str = "itest-passphrase-two";
const BODY: &str = "hello from the integration test\n";

fn secret(text: &str) -> Secret {
    Secret::from_string(text.to_string())
}

fn mount(h: &Harness, path: &str, pw: Option<&str>) -> bool {
    let dev = h.dev(path);
    h.task(&format!("mount {path}"), |ctx| {
        task_mount(
            ctx,
            MountArgs {
                env: &h.env,
                dev: &dev,
                pw: pw.map(secret),
                target: None,
            },
        )
    })
    .is_some()
}

fn umount(h: &Harness, path: &str) -> bool {
    let dev = h.dev(path);
    h.task(&format!("umount {path}"), |ctx| {
        task_umount(
            ctx,
            UmountArgs {
                env: &h.env,
                dev: &dev,
            },
        )
    })
    .is_some()
}

/// The mount point of whatever is mounted anywhere under the device.
fn mount_point(h: &Harness, path: &str) -> Option<String> {
    h.dev(path).all_mounts().into_iter().next()
}

pub fn run_all() -> u32 {
    let h = match Harness::new() {
        Ok(h) => h,
        Err(e) => {
            println!("FAIL setup: {e}");
            return 1;
        }
    };
    scenarios(&h);
    h.fails.get()
}

fn scenarios(h: &Harness) {
    let (a, b) = match (h.new_loop("a"), h.new_loop("b")) {
        (Ok(a), Ok(b)) => (a, b),
        (a, b) => {
            h.fail("setup loop devices", &format!("{a:?} {b:?}"));
            return;
        }
    };
    h.pass(&format!("setup loop devices {a} {b}"));
    if encrypt_mount(h, &a) {
        container(h, &a);
        edit(h, &a);
    }
    format_and_wipe(h, &b);
    wipe_luks(h, &a);
}

/// (1) encrypt with ext4, mount, write, read back, unmount, wrong passphrase, mount again.
fn encrypt_mount(h: &Harness, a: &str) -> bool {
    let dev = h.dev(a);
    let done = h.task("encrypt (ext4) on the loop device", |ctx| {
        task_encrypt(
            ctx,
            EncryptArgs {
                env: &h.env,
                dev: &dev,
                pw: secret(PW1),
                fs: "ext4".into(),
                label: "cvtest".into(),
                keep_open: false,
            },
        )
    });
    if done.is_none() {
        return false;
    }
    let locked = h.dev(a);
    h.check(
        "encrypted loop shows crypto_LUKS and no mapping",
        locked.is_luks() && locked.mapper().is_none(),
        &format!("fstype {:?}", locked.fstype),
    );
    if !mount(h, a, Some(PW1)) {
        return false;
    }
    let Some(mnt) = mount_point(h, a) else {
        h.fail("mount point", "none after mount");
        return false;
    };
    let file = Path::new(&mnt).join("note.txt");
    let wrote = fs::write(&file, BODY).and_then(|_| fs::read_to_string(&file));
    h.check(
        "write and read back a file",
        matches!(&wrote, Ok(t) if t == BODY),
        &format!("{wrote:?}"),
    );
    let owner = fs::metadata(&mnt).map(|m| m.uid()).unwrap_or(u32::MAX);
    h.check(
        "ext4 root owned by the user",
        owner == UID,
        &format!("uid {owner}"),
    );
    if !umount(h, a) {
        return false;
    }
    h.check(
        "umount locked the volume",
        h.dev(a).mapper().is_none() && h.mount_of(a).is_none(),
        "mapping or mount left",
    );
    let dev = h.dev(a);
    h.task_wrong_pw("wrong passphrase is rejected", |ctx| {
        task_mount(
            ctx,
            MountArgs {
                env: &h.env,
                dev: &dev,
                pw: Some(secret("not-the-passphrase")),
                target: None,
            },
        )
    });
    if !mount(h, a, Some(PW1)) {
        return false;
    }
    let again = mount_point(h, a).map(|m| fs::read_to_string(Path::new(&m).join("note.txt")));
    h.check(
        "file is still there after remount",
        matches!(&again, Some(Ok(t)) if t == BODY),
        &format!("{again:?}"),
    )
}

/// (2) a container file on the mounted volume, unmount it, attach it again.
fn container(h: &Harness, a: &str) {
    let Some(mnt) = mount_point(h, a) else {
        h.fail("container: volume is not mounted", "");
        return;
    };
    let file = format!("{mnt}/box.img");
    h.register_container(&file);
    let made = h.task("create container", |ctx| {
        task_container(
            ctx,
            ContainerArgs {
                env: &h.env,
                mnt: mnt.clone(),
                filename: "box.img".into(),
                size: 64 * 1024 * 1024,
                pw: secret(PW1),
                fs: "ext4".into(),
                label: "boxlabel".into(),
                fill_random: false,
            },
        )
    });
    if made.is_none() {
        return;
    }
    let Some(root) = h.container_root(&file) else {
        h.fail(
            "container is unlocked and listed",
            "no device tree has its mapping",
        );
        return;
    };
    h.pass("container is unlocked and listed");
    let inner = root.all_mounts().into_iter().next();
    if let Some(inner) = &inner {
        let _ = fs::write(Path::new(inner).join("inside.txt"), BODY);
    }
    let down = h.task("umount container", |ctx| {
        task_umount(
            ctx,
            UmountArgs {
                env: &h.env,
                dev: &root,
            },
        )
    });
    if down.is_none() {
        return;
    }
    h.check(
        "container closed",
        h.container_root(&file).is_none(),
        "mapping still present",
    );
    let attached = h.task("attach container", |ctx| {
        task_attach(
            ctx,
            AttachArgs {
                env: &h.env,
                file: file.clone(),
                pw: secret(PW1),
            },
        )
    });
    if attached.is_none() {
        return;
    }
    let root = h.container_root(&file);
    let seen = root
        .as_ref()
        .and_then(|r| r.all_mounts().into_iter().next())
        .map(|m| fs::read_to_string(Path::new(&m).join("inside.txt")));
    h.check(
        "attached container holds the file written earlier",
        matches!(&seen, Some(Ok(t)) if t == BODY),
        &format!("{seen:?}"),
    );
    if let Some(root) = root {
        h.task("umount attached container", |ctx| {
            task_umount(
                ctx,
                UmountArgs {
                    env: &h.env,
                    dev: &root,
                },
            )
        });
    }
}

/// (3) relabel and change the passphrase, then old fails and new works.
fn edit(h: &Harness, a: &str) {
    let dev = h.dev(a);
    let Some(mapper) = dev.mapper().map(|m| m.path.clone()) else {
        h.fail("edit: volume is not unlocked", "");
        return;
    };
    let edited = h.task("edit labels and passphrase", |ctx| {
        task_edit(
            ctx,
            EditArgs {
                env: &h.env,
                dev: &dev,
                changes: EditChanges {
                    partname: None,
                    lukslabel: Some("cvnew".into()),
                    fslabel: Some(FsLabelChange {
                        fsdev: mapper.clone(),
                        fstype: "ext4".into(),
                        label: "fsnew".into(),
                    }),
                    newpw: Some(PassphraseChange {
                        current: secret(PW1),
                        new: secret(PW2),
                    }),
                },
            },
        )
    });
    if edited.is_none() {
        return;
    }
    let after = h.dev(a);
    let fs_label = after.mapper().map(|m| m.label.clone()).unwrap_or_default();
    h.check(
        "LUKS label changed",
        after.label == "cvnew",
        &format!("{:?}", after.label),
    );
    h.check(
        "filesystem label changed",
        fs_label == "fsnew",
        &format!("{fs_label:?}"),
    );
    if !umount(h, a) {
        return;
    }
    let dev = h.dev(a);
    h.task_wrong_pw("old passphrase fails", |ctx| {
        task_mount(
            ctx,
            MountArgs {
                env: &h.env,
                dev: &dev,
                pw: Some(secret(PW1)),
                target: None,
            },
        )
    });
    if mount(h, a, Some(PW2)) {
        let there = mount_point(h, a).map(|m| fs::read_to_string(Path::new(&m).join("note.txt")));
        h.check(
            "new passphrase works and data is intact",
            matches!(&there, Some(Ok(t)) if t == BODY),
            &format!("{there:?}"),
        );
        umount(h, a);
    }
}

/// (4) format to exfat and to vfat, mount, check ownership options; then (5) quick wipe.
fn format_and_wipe(h: &Harness, b: &str) {
    let have = available_fs(&RealSys);
    for fs_name in ["exfat", "vfat"] {
        if !have.contains(&fs_name) {
            h.skip(&format!("format {fs_name}"), "no mkfs program");
            continue;
        }
        let dev = h.dev(b);
        let done = h.task(&format!("format {fs_name}"), |ctx| {
            task_format(
                ctx,
                FormatArgs {
                    env: &h.env,
                    dev: &dev,
                    fs: fs_name.into(),
                    label: "cvfmt".into(),
                },
            )
        });
        if done.is_none() {
            continue;
        }
        let after = h.dev(b);
        let Some(mnt) = after.mounts.first().cloned() else {
            h.fail(&format!("{fs_name} is mounted"), "no mount point");
            continue;
        };
        let line = h.mount_line(&mnt);
        let want = format!("uid={UID}");
        // A FUSE mount (exfat-fuse) reports the mounting user (root) as user_id; the uid= option still
        // reaches the driver, so for fuseblk the ownership check below is the proof.
        let is_fuse = line.contains(" fuseblk ");
        h.check(
            &format!("{fs_name} mounted with uid/gid options"),
            is_fuse || line.contains(&want),
            &line,
        );
        let owner = fs::metadata(&mnt).map(|m| m.uid()).unwrap_or(u32::MAX);
        h.check(
            &format!("{fs_name} root owned by the user"),
            owner == UID,
            &format!("uid {owner}"),
        );
        let file = Path::new(&mnt).join("f.txt");
        let io = fs::write(&file, BODY).and_then(|_| fs::read_to_string(&file));
        h.check(
            &format!("{fs_name} write and read back"),
            matches!(&io, Ok(t) if t == BODY),
            &format!("{io:?}"),
        );
    }
    wipe_quick(h, b, "filesystem");
}

fn wipe_quick(h: &Harness, path: &str, what: &str) {
    let dev = h.dev(path);
    let done = h.task(&format!("wipe quick ({what})"), |ctx| {
        task_wipe(
            ctx,
            WipeArgs {
                env: &h.env,
                dev: &dev,
                mode: WipeMode::Quick,
            },
        )
    });
    if done.is_some() {
        let after = h.dev(path);
        h.check(
            &format!("lsblk shows no fstype after the wipe ({what})"),
            after.fstype.is_empty() && after.children.is_empty(),
            &format!("fstype {:?}", after.fstype),
        );
    }
}

/// (5) again on the LUKS loop: the header is gone.
fn wipe_luks(h: &Harness, a: &str) {
    wipe_quick(h, a, "LUKS");
}
