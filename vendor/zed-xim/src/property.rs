use alloc::format;
use alloc::string::String;

/// The data of the client message that carries `message` by itself, padded
/// with zeros, or `None` if it has to go through a property.
///
/// A client message holds 20 bytes, so a longer message goes through a property
/// whatever `TRANSPORT_MAX` the server announced.
pub fn client_message_data(message: &[u8], transport_max: usize) -> Option<[u8; 20]> {
    if message.len() >= transport_max {
        return None;
    }
    let mut data = [0; 20];
    data.get_mut(..message.len())?.copy_from_slice(message);
    Some(data)
}

/// Number of distinct property names used to pass large XIM requests.
///
/// Xlib cycles through `_clientN` for N in 0..=20. IBus' IMdkit grows an
/// offset cache by one entry per distinct property atom and corrupts its heap
/// past 22 atoms, so the set must stay bounded.
const DATA_PROPERTY_COUNT: u16 = 21;

/// Name of the property that carries the request with this sequence number.
pub fn data_property_name(sequence: u16) -> String {
    format!("_XIM_DATA_{}", sequence % DATA_PROPERTY_COUNT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::collections::BTreeSet;

    #[test]
    fn long_messages_go_through_a_property() {
        for transport_max in [0, 20, 21, 24, 1024, usize::MAX] {
            for len in [21, 24, 1024, 4096] {
                assert_eq!(
                    client_message_data(&alloc::vec![1; len], transport_max),
                    None
                );
            }
        }
    }

    #[test]
    fn short_messages_below_transport_max_go_in_a_client_message() {
        let mut padded = [0; 20];
        padded[..8].fill(1);
        assert_eq!(client_message_data(&[1; 8], 21), Some(padded));
        assert_eq!(client_message_data(&[1; 20], 21), Some([1; 20]));
        assert_eq!(client_message_data(&[1; 20], 20), None);
    }

    #[test]
    fn property_names_stay_bounded() {
        let names: BTreeSet<_> = (0..=u16::MAX).map(data_property_name).collect();
        assert_eq!(names.len(), DATA_PROPERTY_COUNT as usize);
    }
}
