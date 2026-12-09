//! Which row an unmount or mount acts on.

use crate::config;
use crate::device::{find, Dev};

/// A mapper acts on the encrypted volume it opens; a bare disk with exactly one usable partition (encrypted, or with a filesystem other than swap) acts on that partition; anything else on itself.
/// `roots` is the list `dev` comes from (a mapper's parent is looked up there); when the parent is missing or has no path, `dev` itself is returned.
pub fn volume_of<'a>(roots: &'a [Dev], dev: &'a Dev) -> &'a Dev {
    if dev.dev_type == config::DEV_CRYPT {
        if let Some(parent) = dev.parent.as_ref().filter(|p| !p.path.is_empty()) {
            return find(roots, &parent.path).unwrap_or(dev);
        }
    }
    if dev.dev_type == config::DEV_DISK && dev.fstype.is_empty() {
        let mut usable = dev
            .children
            .iter()
            .filter(|c| c.is_luks() || (!c.fstype.is_empty() && c.fstype != config::FS_SWAP));
        if let (Some(only), None) = (usable.next(), usable.next()) {
            return only;
        }
    }
    dev
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::parse_devices;

    fn host() -> Vec<Dev> {
        parse_devices(include_str!("../tests/fixtures/linux_host.json"), false).unwrap()
    }

    mod volume_of {
        use super::*;

        #[test]
        fn mapper_returns_its_luks_parent() {
            // Arrange
            let roots = host();
            let mapper = find(&roots, "/dev/mapper/cryptic-vaults_sdb1").unwrap();
            // Act
            let v = volume_of(&roots, mapper);
            // Assert
            assert_eq!(v.path, "/dev/sdb1");
        }

        #[test]
        fn mapper_whose_parent_is_missing_returns_itself() {
            // Arrange
            let roots = host();
            let mapper = find(&roots, "/dev/mapper/cryptic-vaults_sdb1").unwrap();
            // Act
            let v = volume_of(&[], mapper);
            // Assert
            assert_eq!(v.path, mapper.path);
        }

        #[test]
        fn mapper_whose_parent_has_no_path_returns_itself() {
            // Arrange: two roots without a path, so a lookup of "" would find the wrong one
            let json = r#"{"blockdevices":[
              {"name":"sdq","type":"disk","children":[
                {"name":"c","type":"crypt","path":"/dev/mapper/c","fstype":"ext4"}]},
              {"name":"sdr","type":"disk"}]}"#;
            let roots = parse_devices(json, false).unwrap();
            let mapper = find(&roots, "/dev/mapper/c").unwrap();
            // Act
            let v = volume_of(&roots, mapper);
            // Assert
            assert_eq!(v.path, "/dev/mapper/c");
        }

        #[test]
        fn disk_with_one_luks_partition_returns_the_partition() {
            // Arrange
            let roots = host();
            let disk = find(&roots, "/dev/sda").unwrap();
            // Act
            let v = volume_of(&roots, disk);
            // Assert
            assert_eq!(v.path, "/dev/sda1");
        }

        #[test]
        fn disk_with_two_usable_partitions_returns_the_disk() {
            // Arrange
            let roots = host();
            let disk = find(&roots, "/dev/nvme0n1").unwrap();
            // Act
            let v = volume_of(&roots, disk);
            // Assert
            assert_eq!(v.path, "/dev/nvme0n1");
        }

        #[test]
        fn disk_whose_only_partition_is_swap_returns_the_disk() {
            // Arrange
            let json = r#"{"blockdevices":[{"name":"sdq","kname":"sdq","path":"/dev/sdq","type":"disk","size":1,
                "children":[{"name":"sdq1","kname":"sdq1","path":"/dev/sdq1","type":"part","size":1,"fstype":"swap"}]}]}"#;
            let roots = parse_devices(json, false).unwrap();
            // Act
            let v = volume_of(&roots, &roots[0]);
            // Assert
            assert_eq!(v.path, "/dev/sdq");
        }

        #[test]
        fn disk_with_a_filesystem_of_its_own_returns_the_disk() {
            // Arrange
            let json = r#"{"blockdevices":[{"name":"sdq","kname":"sdq","path":"/dev/sdq","type":"disk","size":1,"fstype":"ext4",
                "children":[{"name":"sdq1","kname":"sdq1","path":"/dev/sdq1","type":"part","size":1,"fstype":"ext4"}]}]}"#;
            let roots = parse_devices(json, false).unwrap();
            // Act
            let v = volume_of(&roots, &roots[0]);
            // Assert
            assert_eq!(v.path, "/dev/sdq");
        }

        #[test]
        fn disk_without_partitions_returns_the_disk() {
            // Arrange
            let roots = host();
            let disk = find(&roots, "/dev/sdc").unwrap();
            // Act
            let v = volume_of(&roots, disk);
            // Assert
            assert_eq!(v.path, "/dev/sdc");
        }

        #[test]
        fn partition_returns_itself() {
            // Arrange
            let roots = host();
            let part = find(&roots, "/dev/sdb1").unwrap();
            // Act
            let v = volume_of(&roots, part);
            // Assert
            assert_eq!(v.path, "/dev/sdb1");
        }

        #[test]
        fn loop_with_mapper_returns_itself() {
            // Arrange
            let roots = host();
            let l = find(&roots, "/dev/loop0").unwrap();
            // Act
            let v = volume_of(&roots, l);
            // Assert
            assert_eq!(v.path, "/dev/loop0");
        }
    }
}
