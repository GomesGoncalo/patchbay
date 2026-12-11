//! Names for devices that survive replugging and rebooting.
//!
//! Numbers such as `/dev/video0` or `/dev/ttyUSB1` are handed out in the order
//! devices appear, so two of them can swap. udev keeps links that do not.

/// Shell functions shared by the scripts that list devices.
///
/// `usb_device SYSFS_DIR` prints the directory of the USB device above it.
/// `stable_path NODE SUBSYSTEM USB_DIR` prints the best link to `NODE`: by
/// identity if the device has a serial number, otherwise by the port it is
/// plugged into, since two identical devices without one share an identity.
pub const FUNCTIONS: &str = r#"
usb_device() {
  local dir=$1
  while [ "${#dir}" -gt 1 ]; do
    if [ -r "$dir/idVendor" ]; then echo "$dir"; return; fi
    dir=${dir%/*}
  done
}
stable_path() {
  local kinds=by-path kind link
  if [ -n "$3" ] && [ -s "$3/serial" ]; then kinds="by-id by-path"; fi
  for kind in $kinds; do
    for link in "/dev/$2/$kind"/*; do
      if [ "$(readlink -f "$link")" = "$1" ]; then echo "$link"; return; fi
    done
  done
  echo "$1"
}
"#;

/// Whether `path` is one of udev's links under `/dev/<subsystem>/`.
pub fn is_stable_link(path: &str, subsystem: &str) -> bool {
    ["by-id", "by-path"].iter().any(|kind| {
        path.strip_prefix(&format!("/dev/{subsystem}/{kind}/"))
            .is_some_and(|name| {
                !name.is_empty()
                    && !name.starts_with('.')
                    && name
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || "._-:+".contains(c))
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_udev_links() {
        assert!(is_stable_link(
            "/dev/v4l/by-id/usb-Cam_SN1-video-index0",
            "v4l"
        ));
        assert!(is_stable_link(
            "/dev/serial/by-path/pci-0000:67:00.0-usb-0:4:1.0-port0",
            "serial"
        ));
    }

    #[test]
    fn rejects_anything_that_could_point_elsewhere() {
        for path in [
            "/dev/v4l/by-id/",
            "/dev/v4l/by-id/..",
            "/dev/v4l/by-id/a/../../sda",
            "/dev/v4l/by-id/a b",
            "/dev/v4l/by-uuid/x",
            "/dev/serial/by-id/x",
        ] {
            assert!(!is_stable_link(path, "v4l"), "{path}");
        }
    }

    #[test]
    fn a_device_without_a_link_keeps_its_node() {
        let script = format!("{FUNCTIONS}\nstable_path /dev/nonexistent v4l ''");
        let output = std::process::Command::new("bash")
            .args(["-c", &script])
            .output()
            .unwrap();
        assert_eq!(output.stdout, b"/dev/nonexistent\n");
    }
}
