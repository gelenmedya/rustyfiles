//! Identify the disk a queued copy or move will write to (issue 7978).

use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

pub struct Destination {
    pub disk: Option<u64>,
    device: u64,
    directory: Option<u64>,
}

impl Destination {
    pub fn read(dest: &Path) -> io::Result<Self> {
        // The copy can create a missing folder. Use its closest existing parent in that case.
        let mut path = dest;
        let metadata = loop {
            match fs::metadata(path) {
                Ok(m) => break m,
                Err(e) if e.kind() == io::ErrorKind::NotFound => path = path.parent().ok_or(e)?,
                Err(e) => return Err(e),
            }
        };
        let device = metadata.dev();
        let node = format!("/sys/dev/block/{}:{}", libc::major(device), libc::minor(device));
        let disk = fs::canonicalize(node).ok().and_then(|p| disk_sequence(&p));
        Ok(Self { disk, device, directory: (path == dest).then(|| metadata.ino()) })
    }

    pub fn still_there(&self, dest: &Path) -> bool {
        Self::read(dest).is_ok_and(|now| {
            self.device == now.device && self.disk == now.disk
                && (self.directory.is_none() || self.directory == now.directory)
        })
    }
}

fn disk_sequence(node: &Path) -> Option<u64> {
    // A partition's parent is its disk. The kernel gives a reconnected drive a new diskseq
    // even if it reuses the same device number. Virtual devices can share backing disks.
    if node.starts_with("/sys/devices/virtual") {
        return None;
    }
    let disk = if node.join("partition").try_exists().ok()? { node.parent()? } else { node };
    fs::read_to_string(disk.join("diskseq")).ok()?.trim().parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partitions_and_the_whole_disk_share_a_queue() {
        let disk = std::env::temp_dir().join(format!("rf-queue-disk-{}", std::process::id()));
        fs::create_dir(&disk).unwrap();
        fs::write(disk.join("diskseq"), "18\n").unwrap();
        for partition in ["nvme0n1p1", "nvme0n1p2"] {
            let path = disk.join(partition);
            fs::create_dir(&path).unwrap();
            fs::write(path.join("partition"), "1\n").unwrap();
            assert_eq!(disk_sequence(&path), Some(18));
        }
        assert_eq!(disk_sequence(&disk), Some(18));
        fs::write(disk.join("diskseq"), "19\n").unwrap();
        assert_eq!(disk_sequence(&disk.join("nvme0n1p1")), Some(19));
        fs::remove_dir_all(disk).unwrap();
    }

    #[test]
    fn a_missing_disk_keeps_the_shared_queue() {
        assert_eq!(disk_sequence(Path::new("/sys/devices/virtual/block/dm-0")), None);
        assert_eq!(disk_sequence(Path::new("/sys/dev/block/missing")), None);
    }

    #[test]
    fn a_queued_move_checks_the_destination_again() {
        let root = std::env::temp_dir().join(format!("rf-queue-dest-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let dest = root.join("usb");
        let new_folder = Destination::read(&dest).unwrap();
        fs::create_dir(&dest).unwrap();
        assert!(new_folder.still_there(&dest));
        let target = Destination::read(&dest).unwrap();
        assert!(target.still_there(&dest));
        fs::rename(&dest, root.join("old")).unwrap();
        assert!(!target.still_there(&dest));
        fs::create_dir(&dest).unwrap();
        assert!(!target.still_there(&dest));
        fs::remove_dir_all(root).unwrap();
    }
}
