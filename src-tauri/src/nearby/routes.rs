#[cfg(any(windows, target_os = "linux"))]
use std::net::Ipv4Addr;

use super::RemoteRange;

#[cfg(windows)]
pub(super) fn remote_ipv4_ranges() -> Vec<RemoteRange> {
    use std::{ptr, slice};
    use windows::Win32::{
        Foundation::NO_ERROR,
        NetworkManagement::IpHelper::{
            FreeMibTable, GetIpForwardTable2, MIB_IPFORWARD_ROW2, MIB_IPFORWARD_TABLE2,
        },
        Networking::WinSock::AF_INET,
    };

    let mut table: *mut MIB_IPFORWARD_TABLE2 = ptr::null_mut();
    // The API allocates the table with NumEntries rows and owns its layout.
    let mut routes = unsafe {
        if GetIpForwardTable2(AF_INET, &mut table) != NO_ERROR || table.is_null() {
            return Vec::new();
        }
        let entries = slice::from_raw_parts(
            ptr::addr_of!((*table).Table).cast::<MIB_IPFORWARD_ROW2>(),
            (*table).NumEntries as usize,
        );
        let ranges: Vec<_> = entries
            .iter()
            .filter_map(|row| {
                let destination = row.DestinationPrefix;
                if destination.Prefix.si_family != AF_INET {
                    return None;
                }
                let ip = Ipv4Addr::from(destination.Prefix.Ipv4.sin_addr.S_un.S_addr.to_ne_bytes());
                Some((row.Metric, RemoteRange::new(ip, destination.PrefixLength)?))
            })
            .collect();
        FreeMibTable(table.cast());
        ranges
    };
    routes.sort_by_key(|(metric, range)| (*metric, range.prefix, range.start));
    routes.into_iter().map(|(_, range)| range).collect()
}

#[cfg(target_os = "linux")]
pub(super) fn remote_ipv4_ranges() -> Vec<RemoteRange> {
    let Ok(table) = std::fs::read_to_string("/proc/net/route") else {
        return Vec::new();
    };
    let mut routes: Vec<_> = table
        .lines()
        .skip(1)
        .filter_map(|line| {
            let columns: Vec<_> = line.split_whitespace().collect();
            let address = u32::from_str_radix(columns.get(1)?, 16).ok()?;
            let flags = u16::from_str_radix(columns.get(3)?, 16).ok()?;
            let metric = columns.get(6)?.parse::<u32>().ok()?;
            let mask = u32::from_be(u32::from_str_radix(columns.get(7)?, 16).ok()?);
            if flags & 1 == 0 || mask.count_ones() != mask.leading_ones() {
                return None;
            }
            let ip = Ipv4Addr::from(address.to_ne_bytes());
            Some((metric, RemoteRange::new(ip, mask.leading_ones() as u8)?))
        })
        .collect();
    routes.sort_by_key(|(metric, range)| (*metric, range.prefix, range.start));
    routes.into_iter().map(|(_, range)| range).collect()
}

#[cfg(not(any(windows, target_os = "linux")))]
pub(super) fn remote_ipv4_ranges() -> Vec<RemoteRange> {
    Vec::new()
}
