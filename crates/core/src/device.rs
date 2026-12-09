//! The device tree from `lsblk`, what the list shows about it (rows, stats) and the facts the rules ask of it.

use std::ops::Deref;
use std::path::Path;
use std::sync::Arc;

use serde_json::Value;

use crate::config;
use crate::error::OpError;
use crate::naming::human;
use crate::runner::{Cmd, Runner};
use crate::sys::{read_trimmed, Sys};

/// What `lsblk` says about one device. A missing or null text is empty.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DevInfo {
    pub name: String,
    pub kname: String,
    pub path: String,
    pub dev_type: String,
    pub size: u64,
    pub fstype: String,
    pub fsver: String,
    pub label: String,
    pub uuid: String,
    pub model: String,
    pub serial: String,
    pub vendor: String,
    pub tran: String,
    pub rota: bool,
    pub rm: bool,
    pub ro: bool,
    pub hotplug: bool,
    /// Mount points, empty ones dropped (`[SWAP]` included).
    pub mounts: Vec<String>,
    pub pkname: String,
    pub pttype: String,
    pub partlabel: String,
    pub wwn: String,
}

impl DevInfo {
    pub fn is_luks(&self) -> bool {
        self.fstype == config::FS_LUKS
    }

    /// `LUKS2`, `dm-crypt`, `BitLocker`, or empty.
    pub fn enc_label(&self) -> String {
        if self.is_luks() {
            format!("{}{}", config::ENC_LABEL_LUKS, self.fsver)
        } else if self.dev_type == config::DEV_CRYPT {
            config::ENC_LABEL_CRYPT.to_string()
        } else if self.fstype == config::FS_BITLOCKER {
            config::ENC_LABEL_BITLOCKER.to_string()
        } else {
            String::new()
        }
    }
}

/// A disk (a tree root) as seen from any device below it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskFacts {
    pub info: DevInfo,
    /// Any mount of the whole disk is a system mount.
    pub is_system: bool,
    /// Everything below the disk, in tree order, with its depth.
    pub parts: Vec<(usize, DevInfo)>,
}

/// One device with the devices below it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dev {
    pub info: DevInfo,
    pub children: Vec<Dev>,
    /// 0 for a disk (a root).
    pub depth: usize,
    pub parent: Option<Arc<DevInfo>>,
    disk: Arc<DiskFacts>,
}

impl Deref for Dev {
    type Target = DevInfo;
    fn deref(&self) -> &DevInfo {
        &self.info
    }
}

/// Whether a mount point belongs to the running system.
pub fn is_system_mount(mount: &str) -> bool {
    config::SYSTEM_MOUNTS.contains(&mount)
        || config::SYSTEM_MOUNT_PREFIXES
            .iter()
            .any(|p| mount.starts_with(p))
}

impl Dev {
    /// The first child that is an open encryption mapping.
    pub fn mapper(&self) -> Option<&Dev> {
        self.children
            .iter()
            .find(|c| c.dev_type == config::DEV_CRYPT)
    }

    /// This device and everything below it, parents first.
    pub fn walk(&self) -> Vec<&Dev> {
        let mut all = vec![self];
        for c in &self.children {
            all.extend(c.walk());
        }
        all
    }

    pub fn all_mounts(&self) -> Vec<String> {
        self.walk()
            .iter()
            .flat_map(|d| d.mounts.iter().cloned())
            .collect()
    }

    pub fn has_system_mounts(&self) -> bool {
        self.all_mounts().iter().any(|m| is_system_mount(m))
    }

    pub fn disk(&self) -> &DiskFacts {
        &self.disk
    }

    /// Whether the disk this device sits on carries the running system.
    pub fn is_system(&self) -> bool {
        self.disk.is_system
    }

    /// The file behind a loop device; empty for any other.
    pub fn backing_file(&self, sys: &dyn Sys) -> String {
        if self.dev_type != config::DEV_LOOP {
            return String::new();
        }
        let path = format!(
            "{}/{}/{}",
            config::SYSFS_BLOCK,
            self.kname,
            config::SYSFS_LOOP_BACKING_FILE
        );
        read_trimmed(sys, std::path::Path::new(&path))
    }
}

/// The device with this path anywhere in the trees.
pub fn find<'a>(roots: &'a [Dev], path: &str) -> Option<&'a Dev> {
    roots.iter().flat_map(|r| r.walk()).find(|d| d.path == path)
}

// ───────────── parsing ─────────────

struct RawNode {
    info: DevInfo,
    kids: Vec<RawNode>,
}

fn text(v: &Value, key: &str) -> String {
    match v.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn flag(v: &Value, key: &str) -> bool {
    match v.get(key) {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_i64() == Some(1),
        Some(Value::String(s)) => s == "1" || s == "true",
        _ => false,
    }
}

fn size(v: &Value) -> u64 {
    match v.get("size") {
        Some(Value::Number(n)) => n.as_u64().unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse().unwrap_or(0),
        _ => 0,
    }
}

fn mounts(v: &Value) -> Vec<String> {
    v.get("mountpoints")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .filter(|m| !m.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// A node without a name or a type cannot be shown: it is skipped.
fn raw_node(v: &Value) -> Option<RawNode> {
    let info = DevInfo {
        name: text(v, "name"),
        kname: text(v, "kname"),
        path: text(v, "path"),
        dev_type: text(v, "type"),
        size: size(v),
        fstype: text(v, "fstype"),
        fsver: text(v, "fsver"),
        label: text(v, "label"),
        uuid: text(v, "uuid"),
        model: text(v, "model"),
        serial: text(v, "serial"),
        vendor: text(v, "vendor"),
        tran: text(v, "tran"),
        rota: flag(v, "rota"),
        rm: flag(v, "rm"),
        ro: flag(v, "ro"),
        hotplug: flag(v, "hotplug"),
        mounts: mounts(v),
        pkname: text(v, "pkname"),
        pttype: text(v, "pttype"),
        partlabel: text(v, "partlabel"),
        wwn: text(v, "wwn"),
    };
    if info.name.is_empty() || info.dev_type.is_empty() {
        return None;
    }
    let kids = v
        .get("children")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(raw_node).collect())
        .unwrap_or_default();
    Some(RawNode { info, kids })
}

/// Whether this raw lsblk node or any node below it (also one that is dropped for a missing name or type) has a system mount.
fn raw_has_system_mount(v: &Value) -> bool {
    mounts(v).iter().any(|m| is_system_mount(m))
        || v.get("children")
            .and_then(Value::as_array)
            .is_some_and(|kids| kids.iter().any(raw_has_system_mount))
}

fn flatten<'a>(node: &'a RawNode, depth: usize, out: &mut Vec<(usize, &'a DevInfo)>) {
    out.push((depth, &node.info));
    for k in &node.kids {
        flatten(k, depth + 1, out);
    }
}

fn build(node: RawNode, parent: Option<Arc<DevInfo>>, depth: usize, disk: &Arc<DiskFacts>) -> Dev {
    let me = Arc::new(node.info.clone());
    let children = node
        .kids
        .into_iter()
        .map(|k| build(k, Some(me.clone()), depth + 1, disk))
        .collect();
    Dev {
        info: node.info,
        children,
        depth,
        parent,
        disk: disk.clone(),
    }
}

fn starts_with_then_digit(name: &str, prefix: &str) -> bool {
    name.strip_prefix(prefix)
        .and_then(|rest| rest.chars().next())
        .is_some_and(|c| c.is_ascii_digit())
}

fn hidden_root(info: &DevInfo, macos: bool) -> bool {
    config::HIDDEN_ROOT_PREFIXES
        .iter()
        .any(|p| starts_with_then_digit(&info.name, p))
        || (info.dev_type == config::DEV_LOOP && info.size == 0)
        || (macos
            && config::MAC_HIDDEN_ROOT_PREFIXES
                .iter()
                .any(|p| info.name.starts_with(p)))
}

/// The device trees in `lsblk -J -b` output; roots that are never shown (RAM disks, empty loops, the Mac VM's own disks) are left out.
pub fn parse_devices(json: &str, macos: bool) -> Result<Vec<Dev>, OpError> {
    let data: Value = serde_json::from_str(json)
        .map_err(|e| OpError::with_detail("lsblk output could not be read", e.to_string()))?;
    let Some(list) = data.get("blockdevices").and_then(Value::as_array) else {
        return Err(OpError::new("lsblk output has no device list"));
    };
    let mut roots = Vec::new();
    for (raw, node) in list.iter().filter_map(|v| raw_node(v).map(|n| (v, n))) {
        if hidden_root(&node.info, macos) {
            continue;
        }
        let mut all = Vec::new();
        flatten(&node, 0, &mut all);
        let facts = Arc::new(DiskFacts {
            info: node.info.clone(),
            is_system: raw_has_system_mount(raw),
            parts: all
                .iter()
                .skip(1)
                .map(|(d, i)| (*d, (*i).clone()))
                .collect(),
        });
        roots.push(build(node, None, 0, &facts));
    }
    Ok(roots)
}

/// Runs `lsblk` and returns the trees with its raw text (the text is what tells the next rescan nothing changed).
pub fn load_devices(
    runner: &dyn Runner,
    sys: &dyn Sys,
    macos: bool,
) -> Result<(Vec<Dev>, String), OpError> {
    let mut argv = vec!["lsblk"];
    if macos || !sys.path_exists(Path::new(config::UDEV_DATA_DIR)) {
        argv.extend(config::LSBLK_BLKID_PROPERTIES);
    }
    argv.extend(["-J", "-b", "-o", config::LSBLK_COLUMNS]);
    let out = runner.run(
        Cmd::new(&argv)
            .deadline(config::LSBLK_DEADLINE)
            .max_output(config::LSBLK_MAX_OUTPUT),
    )?;
    let roots = parse_devices(&out.stdout, macos)?;
    Ok((roots, out.stdout))
}

/// Without loop devices when the setting says so.
pub fn without_loops(roots: Vec<Dev>, show_loops: bool) -> Vec<Dev> {
    if show_loops {
        roots
    } else {
        roots
            .into_iter()
            .filter(|r| r.dev_type != config::DEV_LOOP)
            .collect()
    }
}

// ───────────── stats ─────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Stats {
    pub disks: usize,
    pub usb: usize,
    pub partitions: usize,
    pub encrypted: usize,
    pub unlocked: usize,
    pub mounted: usize,
}

impl Stats {
    /// Label and count, in the order the stats line shows them.
    pub fn items(&self) -> [(&'static str, usize); 6] {
        let n = [
            self.disks,
            self.usb,
            self.partitions,
            self.encrypted,
            self.unlocked,
            self.mounted,
        ];
        std::array::from_fn(|i| (config::STAT_LABELS[i], n[i]))
    }
}

pub fn stats(roots: &[Dev]) -> Stats {
    let mut s = Stats::default();
    for d in roots.iter().flat_map(|r| r.walk()) {
        let disk = d.dev_type == config::DEV_DISK;
        s.disks += usize::from(disk);
        s.usb += usize::from(disk && d.tran == config::TRAN_USB);
        s.partitions += usize::from(d.dev_type == config::DEV_PART);
        s.encrypted += usize::from(d.is_luks());
        s.unlocked += usize::from(d.is_luks() && d.mapper().is_some());
        s.mounted += usize::from(!d.mounts.is_empty() && d.mounts != [config::SWAP_MOUNT]);
    }
    s
}

// ───────────── rows ─────────────

/// Colour names of the palette; the terminal crate maps them to real colours.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    Plain,
    Text,
    Subtext0,
    Subtext1,
    Overlay0,
    Overlay1,
    Mauve,
    MauveBold,
    Green,
    GreenBold,
    Yellow,
    Teal,
    Peach,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    pub text: String,
    pub style: Style,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cell {
    pub spans: Vec<Span>,
    pub right: bool,
}

impl Cell {
    fn new(text: impl Into<String>, style: Style) -> Self {
        Cell {
            spans: vec![Span {
                text: text.into(),
                style,
            }],
            right: false,
        }
    }

    /// The cell's text without styles.
    pub fn plain(&self) -> String {
        self.spans.iter().map(|s| s.text.as_str()).collect()
    }
}

/// One table row: the device path (its key) and a cell per column of `config::COLUMNS`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub path: String,
    pub cells: Vec<Cell>,
}

/// The tree drawing in front of a device name. `chain` holds, for the levels 1 to the device's own, whether that level's device is the last of its parent.
fn branch(chain: &[bool]) -> String {
    let Some((own_last, above)) = chain.split_last() else {
        return String::new();
    };
    let mut out: String = above
        .iter()
        .map(|last| {
            if *last {
                config::BRANCH_BLANK
            } else {
                config::BRANCH_PIPE
            }
        })
        .collect();
    out.push_str(if *own_last {
        config::BRANCH_LAST
    } else {
        config::BRANCH_MID
    });
    out
}

fn shorten(name: String) -> String {
    if name.chars().count() <= config::NAME_MAX_CHARS {
        return name;
    }
    let cut: String = name.chars().take(config::NAME_MAX_CHARS - 1).collect();
    cut + config::ELLIPSIS
}

fn name_text(d: &Dev, sys: &dyn Sys) -> String {
    let name = if d.dev_type == config::DEV_DISK {
        let mut n = [d.vendor.trim(), d.model.as_str()]
            .iter()
            .filter(|x| !x.is_empty())
            .copied()
            .collect::<Vec<_>>()
            .join(" ");
        if !d.tran.is_empty() {
            n.push_str(&format!("  ({})", d.tran));
        }
        n
    } else if d.dev_type == config::DEV_LOOP {
        let file = d.backing_file(sys);
        std::path::Path::new(&file)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    } else if !d.label.is_empty() {
        d.label.clone()
    } else {
        d.partlabel.clone()
    };
    shorten(name)
}

/// The cells of one device, in column order (INV 1.1).
pub fn cells(d: &Dev, chain: &[bool], sys: &dyn Sys) -> Vec<Cell> {
    let icon = match d.dev_type.as_str() {
        config::DEV_DISK => config::ICON_DISK,
        config::DEV_LOOP => config::ICON_LOOP,
        config::DEV_CRYPT => config::ICON_CRYPT,
        _ => "",
    };
    let device = Cell {
        spans: vec![
            Span {
                text: branch(chain),
                style: Style::Overlay0,
            },
            Span {
                text: format!("{icon}{}", d.name),
                style: if d.depth == 0 {
                    Style::MauveBold
                } else {
                    Style::Text
                },
            },
        ],
        right: false,
    };
    let name = Cell::new(name_text(d, sys), Style::Subtext1);
    let mut size = Cell::new(human(Some(d.size)), Style::Plain);
    size.right = true;

    let has_luks = d.walk().iter().any(|x| x.is_luks());
    let enc = if d.is_luks() || d.dev_type == config::DEV_CRYPT {
        Cell::new(config::ENCRYPTED_YES, Style::GreenBold)
    } else if (d.dev_type == config::DEV_DISK || d.dev_type == config::DEV_LOOP) && has_luks {
        Cell::new(config::ENCRYPTED_PARTIAL, Style::Yellow)
    } else {
        Cell::new(config::ENCRYPTED_NO, Style::Overlay1)
    };
    let label = d.enc_label();
    let enc_type = if label.is_empty() {
        Cell::new(config::EMPTY_CELL, Style::Overlay0)
    } else {
        Cell::new(label, Style::MauveBold)
    };

    let mapper = d.mapper();
    let fs = if d.is_luks() {
        match mapper.map(|m| m.fstype.as_str()).filter(|f| !f.is_empty()) {
            Some(inner) => Cell::new(format!("{inner}{}", config::INSIDE_SUFFIX), Style::Subtext0),
            None => Cell::new(config::EMPTY_CELL, Style::Subtext0),
        }
    } else if d.fstype.is_empty() {
        Cell::new(config::EMPTY_CELL, Style::Overlay0)
    } else {
        Cell::new(d.fstype.clone(), Style::Subtext0)
    };

    let mnts: Vec<String> = if d.mounts.is_empty() {
        mapper.map(Dev::all_mounts).unwrap_or_default()
    } else {
        d.mounts.clone()
    };
    let status = if d.is_luks() || (d.dev_type == config::DEV_LOOP && mapper.is_some()) {
        if !mnts.is_empty() {
            Cell::new(config::STATUS_MOUNTED, Style::Green)
        } else if mapper.is_some() {
            Cell::new(config::STATUS_UNLOCKED, Style::Teal)
        } else {
            Cell::new(config::STATUS_LOCKED, Style::Peach)
        }
    } else if !d.mounts.is_empty() {
        Cell::new(config::STATUS_MOUNTED, Style::Green)
    } else {
        Cell::new(config::EMPTY_CELL, Style::Overlay0)
    };
    let mount = if mnts.is_empty() {
        Cell::new(config::EMPTY_CELL, Style::Overlay0)
    } else {
        Cell::new(mnts.join(", "), Style::Text)
    };
    vec![device, name, size, enc, enc_type, fs, status, mount]
}

fn add_rows(d: &Dev, chain: &mut Vec<bool>, sys: &dyn Sys, out: &mut Vec<Row>) {
    out.push(Row {
        path: d.path.clone(),
        cells: cells(d, chain, sys),
    });
    for (i, c) in d.children.iter().enumerate() {
        chain.push(i + 1 == d.children.len());
        add_rows(c, chain, sys, out);
        chain.pop();
    }
}

/// Every row of the table, trees flattened in display order.
pub fn rows(roots: &[Dev], sys: &dyn Sys) -> Vec<Row> {
    let mut out = Vec::new();
    for r in roots {
        add_rows(r, &mut Vec::new(), sys, &mut out);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runner::{FakeRunner, Output, RunError};
    use crate::sys::FakeSys;

    const HOST: &str = include_str!("../tests/fixtures/linux_host.json");
    const MAC: &str = include_str!("../tests/fixtures/mac_vm.json");

    fn host() -> Vec<Dev> {
        parse_devices(HOST, false).unwrap()
    }

    fn paths(roots: &[Dev]) -> Vec<&str> {
        roots.iter().map(|r| r.path.as_str()).collect()
    }

    fn one(json: &str) -> Vec<Dev> {
        parse_devices(json, false).unwrap()
    }

    /// A disk with the given extra fields and children, as lsblk JSON.
    fn disk_json(extra: &str, children: &str) -> String {
        format!(
            r#"{{"blockdevices":[{{"name":"sdx","kname":"sdx","path":"/dev/sdx","type":"disk","size":1000{extra},"children":[{children}]}}]}}"#
        )
    }

    fn node_json(name: &str, typ: &str, extra: &str, children: &str) -> String {
        format!(
            r#"{{"name":"{name}","kname":"{name}","path":"/dev/{name}","type":"{typ}","size":2048{extra},"children":[{children}]}}"#
        )
    }

    mod parse_devices {
        use super::*;

        #[test]
        fn system_mount_on_a_dropped_child_still_marks_the_disk_system() {
            // Arrange: the child has no name, so it is dropped from the tree
            let json = r#"{"blockdevices":[{"name":"sdz","type":"disk","path":"/dev/sdz","children":[
              {"type":"part","mountpoints":["/"]}]}]}"#;
            // Act
            let roots = one(json);
            // Assert
            assert!(roots[0].children.is_empty() && roots[0].is_system());
        }

        #[test]
        fn system_mount_on_a_grandchild_below_a_dropped_child_marks_the_disk_system() {
            // Arrange
            let json = r#"{"blockdevices":[{"name":"sdz","type":"disk","path":"/dev/sdz","children":[
              {"name":"sdz1","type":"part","children":[{"type":"crypt","mountpoints":["/home"]}]}]}]}"#;
            // Act
            let roots = one(json);
            // Assert
            assert!(roots[0].is_system());
        }

        #[test]
        fn data_mounts_only_leave_the_disk_not_system() {
            // Arrange
            let json = r#"{"blockdevices":[{"name":"sdz","type":"disk","children":[
              {"type":"part","mountpoints":["/run/media/ann/x"]}]}]}"#;
            // Act
            let roots = one(json);
            // Assert
            assert!(!roots[0].is_system());
        }

        #[test]
        fn linux_host_keeps_real_disks_and_loop_with_size() {
            // Arrange / Act
            let roots = host();
            // Assert
            assert_eq!(
                paths(&roots),
                [
                    "/dev/nvme0n1",
                    "/dev/sda",
                    "/dev/sdb",
                    "/dev/sdc",
                    "/dev/loop0"
                ]
            );
        }

        #[test]
        fn zram_ram_and_empty_loop_roots_are_dropped() {
            // Arrange
            let json = r#"{"blockdevices":[
              {"name":"zram0","type":"disk","size":1},
              {"name":"ram3","type":"disk","size":1},
              {"name":"ramdisk","type":"disk","size":1,"path":"/dev/ramdisk"},
              {"name":"loop9","type":"loop","size":0},
              {"name":"loop8","type":"loop","size":"0"}]}"#;
            // Act
            let roots = one(json);
            // Assert
            assert_eq!(roots.len(), 1);
            assert_eq!(roots[0].name, "ramdisk");
        }

        #[test]
        fn mac_hides_vm_disks_only_on_macos() {
            // Arrange / Act
            let mac = parse_devices(MAC, true).unwrap();
            let linux = parse_devices(MAC, false).unwrap();
            // Assert
            assert_eq!(paths(&mac), ["/dev/sda"]);
            assert_eq!(paths(&linux), ["/dev/vda", "/dev/sr0", "/dev/sda"]);
        }

        #[test]
        fn flags_accept_bool_number_and_text() {
            // Arrange
            let json = disk_json(
                r#","rota":"1","rm":true,"ro":1,"hotplug":"true""#,
                &node_json("sdx1", "part", r#","rota":"0","ro":"false""#, ""),
            );
            // Act
            let roots = one(&json);
            // Assert
            let d = &roots[0];
            assert!(d.rota && d.rm && d.ro && d.hotplug);
            let p = &d.children[0];
            assert!(!p.rota && !p.ro && !p.rm);
        }

        #[test]
        fn size_accepts_number_text_and_garbage() {
            // Arrange
            let json = r#"{"blockdevices":[
              {"name":"a","type":"disk","size":5},
              {"name":"b","type":"disk","size":" 7 "},
              {"name":"c","type":"disk","size":"many"},
              {"name":"d","type":"disk"}]}"#;
            // Act
            let sizes: Vec<u64> = one(json).iter().map(|d| d.size).collect();
            // Assert
            assert_eq!(sizes, [5, 7, 0, 0]);
        }

        #[test]
        fn null_and_empty_mount_points_are_dropped() {
            // Arrange
            let json = r#"{"blockdevices":[{"name":"a","type":"disk","size":1,"mountpoints":[null,"","/mnt/x","[SWAP]"]}]}"#;
            // Act
            let roots = one(json);
            // Assert
            assert_eq!(roots[0].mounts, ["/mnt/x", "[SWAP]"]);
        }

        #[test]
        fn null_text_fields_become_empty() {
            // Arrange
            let json =
                r#"{"blockdevices":[{"name":"a","type":"disk","size":1,"model":null,"fsver":3}]}"#;
            // Act
            let roots = one(json);
            // Assert
            assert_eq!(
                (roots[0].model.as_str(), roots[0].fsver.as_str()),
                ("", "3")
            );
        }

        #[test]
        fn nodes_without_name_or_type_are_skipped() {
            // Arrange
            let json = r#"{"blockdevices":[{"type":"disk"},{"name":"a"},{"name":"b","type":"disk","size":1,
                "children":[{"size":1},{"name":"b1","type":"part","size":1}]}]}"#;
            // Act
            let roots = one(json);
            // Assert
            assert_eq!(roots.len(), 1);
            assert_eq!(roots[0].children.len(), 1);
        }

        #[test]
        fn not_json_is_an_error_with_detail() {
            // Arrange / Act
            let err = parse_devices("lsblk: not here", false).unwrap_err();
            // Assert
            assert_eq!(err.user, "lsblk output could not be read");
            assert!(!err.detail.is_empty());
        }

        #[test]
        fn missing_device_list_is_an_error() {
            // Arrange / Act
            let err = parse_devices("{}", false).unwrap_err();
            let err2 = parse_devices(r#"{"blockdevices":5}"#, false).unwrap_err();
            // Assert
            assert_eq!(err.user, "lsblk output has no device list");
            assert_eq!(err2, err);
        }

        #[test]
        fn empty_list_gives_no_roots() {
            // Arrange / Act
            let roots = one(r#"{"blockdevices":[]}"#);
            // Assert
            assert!(roots.is_empty());
        }

        #[test]
        fn depths_and_parents_follow_the_tree() {
            // Arrange / Act
            let roots = host();
            let sdb = &roots[2];
            let part = &sdb.children[0];
            let mapper = &part.children[0];
            // Assert
            assert_eq!((sdb.depth, part.depth, mapper.depth), (0, 1, 2));
            assert!(sdb.parent.is_none());
            assert_eq!(
                part.parent.as_ref().map(|p| p.path.as_str()),
                Some("/dev/sdb")
            );
            assert_eq!(
                mapper.parent.as_ref().map(|p| p.path.as_str()),
                Some("/dev/sdb1")
            );
        }
    }

    mod load_devices {
        use super::*;

        fn udev_sys() -> FakeSys {
            FakeSys::new().with_dir(config::UDEV_DATA_DIR)
        }

        #[test]
        fn linux_runs_plain_lsblk_and_returns_snapshot() {
            // Arrange
            let runner = FakeRunner::new().always(&["lsblk"], Output::ok(HOST));
            // Act
            let (roots, raw) = load_devices(&runner, &udev_sys(), false).unwrap();
            // Assert
            assert_eq!(roots.len(), 5);
            assert_eq!(raw, HOST);
            let argv = &runner.argvs()[0];
            assert_eq!(argv[..4], ["lsblk", "-J", "-b", "-o"]);
            assert_eq!(argv[4], config::LSBLK_COLUMNS);
        }

        #[test]
        fn linux_without_udev_database_adds_blkid_properties() {
            // Arrange
            let runner = FakeRunner::new().always(&["lsblk"], Output::ok(HOST));
            // Act
            load_devices(&runner, &FakeSys::new(), false).unwrap();
            // Assert
            assert_eq!(
                runner.argvs()[0][..3],
                ["lsblk", "--properties-by", "file,blkid"]
            );
        }

        #[test]
        fn macos_adds_properties_by_and_hides_vm_disks() {
            // Arrange
            let runner = FakeRunner::new().always(&["lsblk"], Output::ok(MAC));
            // Act
            let (roots, _) = load_devices(&runner, &FakeSys::new(), true).unwrap();
            // Assert
            assert_eq!(paths(&roots), ["/dev/sda"]);
            assert_eq!(
                runner.argvs()[0][..3],
                ["lsblk", "--properties-by", "file,blkid"]
            );
        }

        #[test]
        fn failing_lsblk_is_an_op_error() {
            // Arrange
            let runner = FakeRunner::new().always(&["lsblk"], Output::fail(1, "boom"));
            // Act
            let err = load_devices(&runner, &udev_sys(), false).unwrap_err();
            // Assert
            assert_eq!(err.user, "lsblk failed (exit 1)");
            assert_eq!(err.detail, "boom");
        }

        #[test]
        fn lsblk_not_installed_is_an_op_error() {
            // Arrange
            let runner = FakeRunner::new().on(
                &["lsblk"],
                vec![Err(RunError::Spawn {
                    argv0: "lsblk".into(),
                    source: std::io::Error::from(std::io::ErrorKind::NotFound),
                })],
            );
            // Act
            let err = load_devices(&runner, &udev_sys(), false).unwrap_err();
            // Assert
            assert_eq!(err.user, "lsblk could not be started");
        }

        #[test]
        fn timeout_is_an_op_error() {
            // Arrange
            let runner = FakeRunner::new().on(
                &["lsblk"],
                vec![Err(RunError::Timeout {
                    argv0: "lsblk".into(),
                })],
            );
            // Act
            let err = load_devices(&runner, &udev_sys(), false).unwrap_err();
            // Assert
            assert_eq!(err.user, "lsblk timed out");
        }

        #[test]
        fn garbage_output_is_an_op_error() {
            // Arrange
            let runner = FakeRunner::new().always(&["lsblk"], Output::ok("<html>"));
            // Act
            let err = load_devices(&runner, &udev_sys(), false).unwrap_err();
            // Assert
            assert_eq!(err.user, "lsblk output could not be read");
        }
    }

    mod without_loops {
        use super::*;

        #[test]
        fn hidden_setting_drops_loop_roots() {
            // Arrange / Act
            let roots = without_loops(host(), false);
            // Assert
            assert!(!paths(&roots).contains(&"/dev/loop0"));
            assert_eq!(roots.len(), 4);
        }

        #[test]
        fn shown_setting_keeps_everything() {
            // Arrange / Act
            let roots = without_loops(host(), true);
            // Assert
            assert_eq!(roots.len(), 5);
        }
    }

    mod is_system_mount {
        use super::*;

        #[test]
        fn exact_and_prefix_mounts_are_system() {
            // Arrange / Act / Assert
            for m in [
                "/",
                "/boot",
                "/boot/efi",
                "/home",
                "[SWAP]",
                "/usr/share",
                "/var/lib",
                "/boot/x",
            ] {
                assert!(is_system_mount(m), "{m}");
            }
        }

        #[test]
        fn removable_media_mounts_are_not_system() {
            // Arrange / Act / Assert
            for m in [
                "/mnt/usb",
                "/run/media/ann/x",
                "/media/STICK",
                "/variable",
                "/usrx",
            ] {
                assert!(!is_system_mount(m), "{m}");
            }
        }
    }

    mod dev {
        use super::*;

        #[test]
        fn mapper_is_the_first_crypt_child() {
            // Arrange
            let roots = host();
            // Act
            let sdb1 = find(&roots, "/dev/sdb1").unwrap();
            let sda1 = find(&roots, "/dev/sda1").unwrap();
            // Assert
            assert_eq!(
                sdb1.mapper().map(|m| m.name.as_str()),
                Some("cryptic-vaults_sdb1")
            );
            assert!(sda1.mapper().is_none());
        }

        #[test]
        fn walk_lists_parents_before_children() {
            // Arrange
            let roots = host();
            // Act
            let names: Vec<&str> = roots[2].walk().iter().map(|d| d.name.as_str()).collect();
            // Assert
            assert_eq!(names, ["sdb", "sdb1", "cryptic-vaults_sdb1"]);
        }

        #[test]
        fn all_mounts_collects_the_whole_tree() {
            // Arrange
            let roots = host();
            // Act
            let mounts = roots[0].all_mounts();
            // Assert
            assert_eq!(mounts, ["/boot/efi", "[SWAP]", "/"]);
        }

        #[test]
        fn has_system_mounts_sees_only_system_ones() {
            // Arrange
            let roots = host();
            // Act / Assert
            assert!(roots[0].has_system_mounts());
            assert!(!roots[2].has_system_mounts());
        }

        #[test]
        fn is_system_holds_for_every_device_on_the_system_disk() {
            // Arrange
            let roots = host();
            // Act / Assert
            assert!(roots[0].children.iter().all(Dev::is_system));
            assert!(roots[0].is_system());
            assert!(!find(&roots, "/dev/sda1").unwrap().is_system());
        }

        #[test]
        fn disk_facts_hold_the_disk_and_what_is_below() {
            // Arrange
            let roots = host();
            // Act
            let facts = find(&roots, "/dev/mapper/cryptic-vaults_sdb1")
                .unwrap()
                .disk();
            // Assert
            assert_eq!(facts.info.path, "/dev/sdb");
            let below: Vec<(usize, &str)> = facts
                .parts
                .iter()
                .map(|(d, i)| (*d, i.name.as_str()))
                .collect();
            assert_eq!(below, [(1, "sdb1"), (2, "cryptic-vaults_sdb1")]);
        }

        #[test]
        fn swap_mount_alone_is_a_system_mount() {
            // Arrange
            let roots = one(&disk_json(
                "",
                &node_json("sdx1", "part", r#","mountpoints":["[SWAP]"]"#, ""),
            ));
            // Act / Assert
            assert!(roots[0].is_system());
        }

        #[test]
        fn backing_file_of_a_loop_comes_from_sysfs() {
            // Arrange
            let roots = host();
            let sys = FakeSys::new().with_file(
                "/sys/block/loop0/loop/backing_file",
                "/home/ann/vault.luks\n",
            );
            // Act
            let file = find(&roots, "/dev/loop0").unwrap().backing_file(&sys);
            // Assert
            assert_eq!(file, "/home/ann/vault.luks");
        }

        #[test]
        fn backing_file_unreadable_is_empty() {
            // Arrange
            let roots = host();
            // Act
            let file = find(&roots, "/dev/loop0")
                .unwrap()
                .backing_file(&FakeSys::new());
            // Assert
            assert_eq!(file, "");
        }

        #[test]
        fn backing_file_of_a_non_loop_is_empty_without_reading() {
            // Arrange
            let roots = host();
            let sys = FakeSys::new().with_file("/sys/block/sda/loop/backing_file", "/x");
            // Act
            let file = find(&roots, "/dev/sda").unwrap().backing_file(&sys);
            // Assert
            assert_eq!(file, "");
        }
    }

    mod enc_label {
        use super::*;

        #[test]
        fn luks_carries_its_version() {
            // Arrange
            let roots = host();
            // Act
            let label = find(&roots, "/dev/sda1").unwrap().enc_label();
            // Assert
            assert_eq!(label, "LUKS2");
        }

        #[test]
        fn luks_without_version_is_plain_luks() {
            // Arrange
            let roots = one(&disk_json(r#","fstype":"crypto_LUKS""#, ""));
            // Act / Assert
            assert_eq!(roots[0].enc_label(), "LUKS");
        }

        #[test]
        fn crypt_and_bitlocker_and_plain_have_their_labels() {
            // Arrange
            let roots = host();
            let bl = one(&disk_json(r#","fstype":"BitLocker""#, ""));
            // Act / Assert
            assert_eq!(
                find(&roots, "/dev/mapper/cryptic-vaults_sdb1")
                    .unwrap()
                    .enc_label(),
                "dm-crypt"
            );
            assert_eq!(bl[0].enc_label(), "BitLocker");
            assert_eq!(find(&roots, "/dev/sdc").unwrap().enc_label(), "");
        }
    }

    mod find {
        use super::*;

        #[test]
        fn finds_nested_device_and_misses_unknown() {
            // Arrange
            let roots = host();
            // Act / Assert
            assert!(find(&roots, "/dev/mapper/cryptic-vaults_c_vault").is_some());
            assert!(find(&roots, "/dev/nope").is_none());
        }
    }

    mod stats {
        use super::*;

        #[test]
        fn linux_host_counts() {
            // Arrange
            let roots = host();
            // Act
            let s = stats(&roots);
            // Assert
            assert_eq!(
                s,
                Stats {
                    disks: 4,
                    usb: 3,
                    partitions: 5,
                    encrypted: 3,
                    unlocked: 2,
                    mounted: 4
                }
            );
        }

        #[test]
        fn empty_list_is_all_zero() {
            // Arrange / Act / Assert
            assert_eq!(stats(&[]), Stats::default());
        }

        #[test]
        fn swap_only_mount_is_not_mounted_but_swap_plus_other_is() {
            // Arrange
            let swap = one(&disk_json(
                "",
                &node_json("sdx1", "part", r#","mountpoints":["[SWAP]"]"#, ""),
            ));
            let both = one(&disk_json(
                "",
                &node_json("sdx1", "part", r#","mountpoints":["[SWAP]","/x"]"#, ""),
            ));
            // Act / Assert
            assert_eq!(stats(&swap).mounted, 0);
            assert_eq!(stats(&both).mounted, 1);
        }

        #[test]
        fn items_pair_labels_with_counts_in_order() {
            // Arrange
            let s = Stats {
                disks: 1,
                usb: 2,
                partitions: 3,
                encrypted: 4,
                unlocked: 5,
                mounted: 6,
            };
            // Act
            let items = s.items();
            // Assert
            assert_eq!(
                items,
                [
                    ("DISKS", 1),
                    ("USB", 2),
                    ("PARTITIONS", 3),
                    ("ENCRYPTED", 4),
                    ("UNLOCKED", 5),
                    ("MOUNTED", 6)
                ]
            );
        }
    }

    fn sys_with_loop() -> FakeSys {
        FakeSys::new().with_file(
            "/sys/block/loop0/loop/backing_file",
            "/home/ann/vault.luks\n",
        )
    }

    fn row<'a>(rows: &'a [Row], path: &str) -> &'a Row {
        rows.iter().find(|r| r.path == path).unwrap()
    }

    fn texts(r: &Row) -> Vec<String> {
        r.cells.iter().map(Cell::plain).collect()
    }

    mod rows {
        use super::*;

        #[test]
        fn rows_follow_tree_order_with_one_cell_per_column() {
            // Arrange
            let roots = host();
            // Act
            let all = rows(&roots, &sys_with_loop());
            // Assert
            let order: Vec<&str> = all.iter().map(|r| r.path.as_str()).take(5).collect();
            assert_eq!(
                order,
                [
                    "/dev/nvme0n1",
                    "/dev/nvme0n1p1",
                    "/dev/nvme0n1p2",
                    "/dev/nvme0n1p3",
                    "/dev/sda"
                ]
            );
            assert!(all.iter().all(|r| r.cells.len() == config::COLUMNS.len()));
        }

        #[test]
        fn branches_use_middle_and_last_markers() {
            // Arrange
            let all = rows(&host(), &sys_with_loop());
            // Act
            let dev = |p: &str| row(&all, p).cells[0].plain();
            // Assert
            assert_eq!(dev("/dev/nvme0n1"), "⛁ nvme0n1");
            assert_eq!(dev("/dev/nvme0n1p1"), "├─ nvme0n1p1");
            assert_eq!(dev("/dev/nvme0n1p3"), "└─ nvme0n1p3");
        }

        #[test]
        fn grandchild_under_last_parent_is_indented_with_no_break_spaces() {
            // Arrange
            let all = rows(&host(), &sys_with_loop());
            // Act
            let cell = row(&all, "/dev/mapper/cryptic-vaults_sdb1").cells[0].plain();
            // Assert
            assert_eq!(cell, "\u{a0}\u{a0}\u{a0}└─ ⚿ cryptic-vaults_sdb1");
        }

        #[test]
        fn grandchild_under_middle_parent_gets_a_bar() {
            // Arrange
            let kid = node_json("dm-0", "crypt", "", "");
            let first = node_json("sdx1", "part", "", &kid);
            let second = node_json("sdx2", "part", "", "");
            let roots = one(&disk_json("", &format!("{first},{second}")));
            // Act
            let all = rows(&roots, &FakeSys::new());
            // Assert
            assert_eq!(
                row(&all, "/dev/dm-0").cells[0].plain(),
                "│\u{a0}\u{a0}└─ ⚿ dm-0"
            );
            assert_eq!(row(&all, "/dev/sdx2").cells[0].plain(), "└─ sdx2");
        }

        #[test]
        fn two_grandchildren_use_middle_then_last() {
            // Arrange
            let kids = format!(
                "{},{}",
                node_json("k1", "part", "", ""),
                node_json("k2", "part", "", "")
            );
            let roots = one(&disk_json("", &node_json("sdx1", "part", "", &kids)));
            // Act
            let all = rows(&roots, &FakeSys::new());
            // Assert
            assert_eq!(
                row(&all, "/dev/k1").cells[0].plain(),
                "\u{a0}\u{a0}\u{a0}├─ k1"
            );
            assert_eq!(
                row(&all, "/dev/k2").cells[0].plain(),
                "\u{a0}\u{a0}\u{a0}└─ k2"
            );
        }

        #[test]
        fn empty_list_gives_no_rows() {
            // Arrange / Act / Assert
            assert!(rows(&[], &FakeSys::new()).is_empty());
        }
    }

    mod cells {
        use super::*;

        fn all() -> Vec<Row> {
            rows(&host(), &sys_with_loop())
        }

        #[test]
        fn system_disk_row() {
            // Arrange
            let all = all();
            // Act
            let t = texts(row(&all, "/dev/nvme0n1"));
            // Assert
            assert_eq!(t[1], "Samsung SSD 980  (nvme)");
            assert_eq!(t[2], human(Some(512110190592)));
            assert_eq!(t[3..], ["false", "—", "—", "—", "—"]);
        }

        #[test]
        fn device_cell_styles_depth_zero_bold_and_children_plain_text() {
            // Arrange
            let all = all();
            // Act
            let root = &row(&all, "/dev/sda").cells[0];
            let child = &row(&all, "/dev/sda1").cells[0];
            // Assert
            assert_eq!(root.spans[0].style, Style::Overlay0);
            assert_eq!(root.spans[1].style, Style::MauveBold);
            assert_eq!(child.spans[1].style, Style::Text);
        }

        #[test]
        fn usb_disk_name_trims_vendor_and_adds_transport() {
            // Arrange
            let all = all();
            // Act
            let cell = &row(&all, "/dev/sda").cells[1];
            // Assert
            assert_eq!(cell.plain(), "SanDisk Ultra  (usb)");
            assert_eq!(cell.spans[0].style, Style::Subtext1);
        }

        #[test]
        fn disk_without_vendor_model_or_transport_has_empty_name() {
            // Arrange
            let roots = one(&disk_json("", ""));
            // Act
            let all = rows(&roots, &FakeSys::new());
            // Assert
            assert_eq!(all[0].cells[1].plain(), "");
        }

        #[test]
        fn model_only_disk_has_no_leading_space() {
            // Arrange
            let roots = one(&disk_json(r#","vendor":"  ","model":"Foo""#, ""));
            // Act
            let all = rows(&roots, &FakeSys::new());
            // Assert
            assert_eq!(all[0].cells[1].plain(), "Foo");
        }

        #[test]
        fn long_names_are_cut_to_thirty_characters_with_ellipsis() {
            // Arrange
            let long = "X".repeat(31);
            let exact = "Y".repeat(30);
            let roots = one(&disk_json(&format!(r#","model":"{long}""#), ""));
            let roots2 = one(&disk_json(&format!(r#","model":"{exact}""#), ""));
            // Act
            let cut = rows(&roots, &FakeSys::new())[0].cells[1].plain();
            let kept = rows(&roots2, &FakeSys::new())[0].cells[1].plain();
            // Assert
            assert_eq!(cut, format!("{}…", "X".repeat(29)));
            assert_eq!(cut.chars().count(), 30);
            assert_eq!(kept, exact);
        }

        #[test]
        fn partition_name_prefers_label_then_partition_label() {
            // Arrange
            let all = all();
            // Act
            let labelled = texts(row(&all, "/dev/nvme0n1p1"));
            let partlabelled = texts(row(&all, "/dev/sda1"));
            let neither = texts(row(&all, "/dev/nvme0n1p2"));
            // Assert
            assert_eq!(labelled[1], "EFI");
            assert_eq!(partlabelled[1], "secret");
            assert_eq!(neither[1], "");
        }

        #[test]
        fn loop_name_is_the_backing_files_basename() {
            // Arrange
            let all = all();
            // Act
            let named = texts(row(&all, "/dev/loop0"));
            let unnamed = rows(&host(), &FakeSys::new());
            // Assert
            assert_eq!(named[1], "vault.luks");
            assert_eq!(texts(row(&unnamed, "/dev/loop0"))[1], "");
        }

        #[test]
        fn size_cell_is_right_aligned_and_human() {
            // Arrange
            let all = all();
            // Act
            let cell = &row(&all, "/dev/nvme0n1p1").cells[2];
            // Assert
            assert_eq!(cell.plain(), "512.0M");
            assert!(cell.right);
            assert!(!row(&all, "/dev/nvme0n1p1").cells[1].right);
        }

        #[test]
        fn zero_size_shows_zero_bytes() {
            // Arrange
            let roots = one(r#"{"blockdevices":[{"name":"a","type":"disk"}]}"#);
            // Act
            let all = rows(&roots, &FakeSys::new());
            // Assert
            assert_eq!(all[0].cells[2].plain(), "0B");
        }

        #[test]
        fn locked_luks_partition() {
            // Arrange
            let all = all();
            // Act
            let r = row(&all, "/dev/sda1");
            // Assert
            assert_eq!(texts(r)[3..], ["true", "LUKS2", "—", "● locked", "—"]);
            assert_eq!(r.cells[3].spans[0].style, Style::GreenBold);
            assert_eq!(r.cells[4].spans[0].style, Style::MauveBold);
            assert_eq!(r.cells[6].spans[0].style, Style::Peach);
            assert_eq!(r.cells[7].spans[0].style, Style::Overlay0);
        }

        #[test]
        fn unlocked_and_mounted_luks_partition_shows_inner_filesystem_and_mapper_mount() {
            // Arrange
            let all = all();
            // Act
            let r = row(&all, "/dev/sdb1");
            // Assert
            assert_eq!(
                texts(r)[3..],
                [
                    "true",
                    "LUKS2",
                    "ext4 (inside)",
                    "● mounted",
                    "/run/media/ann/vault"
                ]
            );
            assert_eq!(r.cells[5].spans[0].style, Style::Subtext0);
            assert_eq!(r.cells[6].spans[0].style, Style::Green);
            assert_eq!(r.cells[7].spans[0].style, Style::Text);
        }

        #[test]
        fn unlocked_but_unmounted_luks_is_teal_and_inner_filesystem_missing_is_dash() {
            // Arrange
            let mapper = node_json("dm-1", "crypt", "", "");
            let roots = one(&disk_json(
                "",
                &node_json(
                    "sdx1",
                    "part",
                    r#","fstype":"crypto_LUKS","fsver":"2""#,
                    &mapper,
                ),
            ));
            // Act
            let all = rows(&roots, &FakeSys::new());
            let r = row(&all, "/dev/sdx1");
            // Assert
            assert_eq!(texts(r)[5..], ["—", "● unlocked", "—"]);
            assert_eq!(r.cells[6].spans[0].style, Style::Teal);
        }

        #[test]
        fn crypt_row_is_encrypted_dm_crypt_and_mounted_by_its_own_mount() {
            // Arrange
            let all = all();
            // Act
            let r = row(&all, "/dev/mapper/cryptic-vaults_sdb1");
            // Assert
            assert_eq!(
                texts(r)[3..],
                [
                    "true",
                    "dm-crypt",
                    "ext4",
                    "● mounted",
                    "/run/media/ann/vault"
                ]
            );
        }

        #[test]
        fn disk_holding_luks_is_partially_encrypted_and_plain_disk_is_not() {
            // Arrange
            let all = all();
            // Act
            let usb = &row(&all, "/dev/sda").cells[3];
            let ro = &row(&all, "/dev/sdc").cells[3];
            // Assert
            assert_eq!(usb.plain(), "partial");
            assert_eq!(usb.spans[0].style, Style::Yellow);
            assert_eq!(ro.plain(), "false");
            assert_eq!(ro.spans[0].style, Style::Overlay1);
        }

        #[test]
        fn disk_with_luks_below_but_a_partition_type_stays_false() {
            // Arrange
            let all = all();
            // Act
            let p = &row(&all, "/dev/nvme0n1p3").cells[3];
            // Assert
            assert_eq!(p.plain(), "false");
        }

        #[test]
        fn loop_with_luks_and_mapper_uses_the_luks_status_rules() {
            // Arrange
            let all = all();
            // Act
            let r = row(&all, "/dev/loop0");
            // Assert
            assert_eq!(
                texts(r)[3..],
                [
                    "true",
                    "LUKS2",
                    "ext4 (inside)",
                    "● mounted",
                    "/run/media/ann/inner"
                ]
            );
        }

        #[test]
        fn plain_loop_with_a_mapper_is_unlocked_and_partial() {
            // Arrange
            let mapper = node_json("dm-2", "crypt", "", "");
            let json = format!(
                r#"{{"blockdevices":[{}]}}"#,
                node_json("loop5", "loop", "", &mapper)
            );
            let roots = one(&json);
            // Act
            let all = rows(&roots, &FakeSys::new());
            // Assert
            assert_eq!(texts(&all[0])[6], "● unlocked");
            assert_eq!(texts(&all[0])[3], "false");
        }

        #[test]
        fn plain_loop_with_luks_below_is_partial() {
            // Arrange
            let part = node_json("loop5p1", "part", r#","fstype":"crypto_LUKS""#, "");
            let json = format!(
                r#"{{"blockdevices":[{}]}}"#,
                node_json("loop5", "loop", "", &part)
            );
            let roots = one(&json);
            // Act
            let all = rows(&roots, &FakeSys::new());
            // Assert
            assert_eq!(texts(&all[0])[3], "partial");
        }

        #[test]
        fn mounted_filesystem_row_lists_all_mounts_joined() {
            // Arrange
            let roots = one(&disk_json(
                "",
                &node_json(
                    "sdx1",
                    "part",
                    r#","fstype":"btrfs","mountpoints":["/a","/b"]"#,
                    "",
                ),
            ));
            // Act
            let all = rows(&roots, &FakeSys::new());
            // Assert
            assert_eq!(texts(&all[1])[5..], ["btrfs", "● mounted", "/a, /b"]);
        }

        #[test]
        fn swap_partition_counts_as_mounted_at_swap() {
            // Arrange
            let all = all();
            // Act
            let t = texts(row(&all, "/dev/nvme0n1p2"));
            // Assert
            assert_eq!(t[5..], ["swap", "● mounted", "[SWAP]"]);
        }

        #[test]
        fn bitlocker_partition_shows_its_label_but_is_not_encrypted_true() {
            // Arrange
            let roots = one(&disk_json(
                "",
                &node_json("sdx1", "part", r#","fstype":"BitLocker""#, ""),
            ));
            // Act
            let all = rows(&roots, &FakeSys::new());
            // Assert
            assert_eq!(texts(&all[1])[3..5], ["false", "BitLocker"]);
        }

        #[test]
        fn unformatted_partition_has_dashes() {
            // Arrange
            let roots = one(&disk_json("", &node_json("sdx1", "part", "", "")));
            // Act
            let all = rows(&roots, &FakeSys::new());
            // Assert
            assert_eq!(texts(&all[1])[3..], ["false", "—", "—", "—", "—"]);
            assert_eq!(all[1].cells[5].spans[0].style, Style::Overlay0);
        }

        #[test]
        fn icons_per_type() {
            // Arrange
            let all = all();
            // Act / Assert
            assert!(row(&all, "/dev/sdc").cells[0].plain().starts_with("⛁ "));
            assert!(row(&all, "/dev/loop0").cells[0].plain().starts_with("◫ "));
            assert!(row(&all, "/dev/mapper/cryptic-vaults_sdb1").cells[0]
                .plain()
                .contains("⚿ "));
            assert_eq!(row(&all, "/dev/sdb1").cells[0].plain(), "└─ sdb1");
        }
    }
}
