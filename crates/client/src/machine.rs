//! Which PC this is, for bans. A server gets digests that are different for each server, so
//! that they say nothing about the PC, and servers cannot compare them.

use acre_proto::MachineId;
use windows_registry::LOCAL_MACHINE;
use windows_sys::Win32::System::SystemInformation::{GetSystemFirmwareTable, RSMB};

/// For the server with this identity. The mainboard outlives a new installation of
/// Windows, and Windows a new mainboard.
pub fn ids(server: &str) -> Vec<MachineId> {
    let board = board(&firmware()).map(|id| ("board", id.to_vec()));
    let windows = LOCAL_MACHINE.open(r"SOFTWARE\Microsoft\Cryptography").and_then(|k| k.get_string("MachineGuid"));
    let windows = windows.ok().map(|id| ("windows", id.into_bytes()));
    [board, windows].into_iter().flatten().map(|(kind, id)| disguise(server, kind, &id)).collect()
}

fn disguise(server: &str, kind: &str, id: &[u8]) -> MachineId {
    let text = [b"CRATE\n", server.as_bytes(), b"\n", kind.as_bytes(), b"\n", id].concat();
    MachineId(ring::digest::digest(&ring::digest::SHA256, &text).as_ref().try_into().expect("32 bytes"))
}

/// What the mainboard says about itself (SMBIOS).
fn firmware() -> Vec<u8> {
    unsafe {
        let size = GetSystemFirmwareTable(RSMB, 0, std::ptr::null_mut(), 0);
        let mut table = vec![0; size as usize];
        let size = GetSystemFirmwareTable(RSMB, 0, table.as_mut_ptr().cast(), size);
        table.truncate(size as usize);
        table
    }
}

/// The unique id among that, if it has one.
fn board(table: &[u8]) -> Option<[u8; 16]> {
    // After a head of 8 bytes come structures, each with a kind, a length, and texts that
    // end with two zeros.
    let mut rest = table.get(8..)?;
    loop {
        let (kind, length) = (*rest.first()?, *rest.get(1)? as usize);
        if kind == 1 {
            let id = rest.get(..length)?.get(8..24)?.try_into().ok()?;
            return Some(id).filter(is_unique);
        }
        let texts = rest.get(length.max(4)..)?;
        rest = &texts[texts.windows(2).position(|w| w == [0, 0])? + 2..];
    }
}

/// Some manufacturers never fill it in.
fn is_unique(id: &[u8; 16]) -> bool {
    const EXAMPLE: [u8; 16] = [0, 2, 0, 3, 0, 4, 0, 5, 0, 6, 0, 7, 0, 8, 0, 9];
    *id != EXAMPLE && id.iter().any(|b| *b != id[0])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pc_is_the_same_on_one_server_only() {
        let here = ids("a");
        assert!(!here.is_empty());
        assert_eq!(here, ids("a"));
        assert!(ids("b").iter().all(|id| !here.contains(id)));
    }

    #[test]
    fn the_board_is_found_if_it_is_there() {
        let id: [u8; 16] = std::array::from_fn(|i| i as u8 * 3 + 1);
        let table = |id: &[u8]| {
            let mut t = vec![0; 8];
            // One with texts and one without come first.
            t.extend([0, 5, 0, 0, 9]);
            t.extend(b"Maker\0Version\0\0");
            t.extend([2, 4, 0, 0, 0, 0]);
            t.extend([1, 8 + id.len() as u8, 0, 0, 1, 2, 3, 4]);
            t.extend(id);
            t.extend([0, 0]);
            t
        };
        assert_eq!(board(&table(&id)), Some(id));
        // As old as from before there were ids; not filled in; cut off anywhere.
        assert_eq!(board(&table(&[])), None);
        assert_eq!(board(&table(&[255; 16])), None);
        assert_eq!(board(&table(&[0, 2, 0, 3, 0, 4, 0, 5, 0, 6, 0, 7, 0, 8, 0, 9])), None);
        let whole = table(&id);
        for length in 0..whole.len() - 2 {
            assert_eq!(board(&whole[..length]), None, "{length}");
        }
    }
}
