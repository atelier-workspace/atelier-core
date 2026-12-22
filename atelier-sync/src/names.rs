//! A device's id as the name of a service on the local network: its 32
//! bytes in lowercase base32 without padding, 52 characters (a name holds
//! 63 at most, hexadecimal takes 64). Atelier 0.1.0 wrote it the same way:
//! the devices of both versions find each other, and an older one is told
//! to update.

use iroh::EndpointId;

/// Base32's letters (RFC 4648), in lowercase.
const LETTERS: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";

/// The name `device` announces itself under.
pub(crate) fn name_of(device: EndpointId) -> String {
    let mut name = String::with_capacity(52);
    let mut waiting_bits = 0u32;
    let mut waiting_count = 0;
    for byte in device.as_bytes() {
        waiting_bits = (waiting_bits << 8) | u32::from(*byte);
        waiting_count += 8;
        while waiting_count >= 5 {
            waiting_count -= 5;
            name.push(letter((waiting_bits >> waiting_count) & 31));
        }
        waiting_bits &= (1 << waiting_count) - 1;
    }
    if waiting_count > 0 {
        name.push(letter((waiting_bits << (5 - waiting_count)) & 31));
    }
    name
}

/// The letter of five bits.
fn letter(five_bits: u32) -> char {
    char::from(LETTERS[five_bits as usize])
}

/// The device announced as `name`, `None` if it isn't a device's name.
pub(crate) fn device_of(name: &str) -> Option<EndpointId> {
    // The longer hexadecimal form is another way iroh writes ids, never
    // announced.
    if name.len() != 52 {
        return None;
    }
    name.parse().ok()
}

#[cfg(test)]
mod tests {
    use iroh::SecretKey;

    use super::*;

    #[test]
    fn a_name_gives_its_device_back() {
        for secret in 0..=255 {
            let device = SecretKey::from_bytes(&[secret; 32]).public();
            let name = name_of(device);
            assert_eq!(name.len(), 52);
            assert_eq!(device_of(&name), Some(device));
        }
    }

    #[test]
    fn another_name_is_no_device() {
        for name in ["", "printer", "é", &"a".repeat(64), &"1".repeat(52)] {
            assert_eq!(device_of(name), None, "{name}");
        }
    }
}
