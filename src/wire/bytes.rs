use crate::model::{ChannelOrder, Code, Fault, Order, Result};

pub fn word_order(value: u8, code: Code, offset: u64) -> Result<Order> {
    match value {
        0 => Ok(Order::Little),
        1 => Ok(Order::Big),
        _ => Err(Fault::new(code, format!("unknown byte order {value}")).at(offset)),
    }
}

/// Decode a channel descriptor's order byte (descriptor offset 7). The fault
/// is pinned to that descriptor byte, so the caller can attribute the bad
/// channel to its own group without touching neighboring groups.
pub fn channel_order(value: u8, offset: u64) -> Result<ChannelOrder> {
    ChannelOrder::from_code(value).ok_or_else(|| {
        Fault::new(
            Code::Layout,
            format!("unknown channel byte order {value} (expected 0 inherit, 1 le, 2 be)"),
        )
        .at(offset)
    })
}

pub const fn order_code(order: Order) -> u8 {
    match order {
        Order::Little => 0,
        Order::Big => 1,
    }
}

pub fn require_zero(bytes: &[u8], code: Code, offset: u64) -> Result<()> {
    if let Some(index) = bytes.iter().position(|value| *value != 0) {
        return Err(Fault::new(code, "reserved byte must be zero").at(offset + index as u64));
    }
    Ok(())
}

pub fn u16_at(data: &[u8], start: usize) -> u16 {
    u16::from_le_bytes(data[start..start + 2].try_into().expect("fixed field"))
}

pub fn u32_at(data: &[u8], start: usize) -> u32 {
    u32::from_le_bytes(data[start..start + 4].try_into().expect("fixed field"))
}

pub fn u64_at(data: &[u8], start: usize) -> u64 {
    u64::from_le_bytes(data[start..start + 8].try_into().expect("fixed field"))
}

pub fn i64_at(data: &[u8], start: usize) -> i64 {
    i64::from_le_bytes(data[start..start + 8].try_into().expect("fixed field"))
}

pub fn put(data: &mut [u8], start: usize, bytes: &[u8]) {
    data[start..start + bytes.len()].copy_from_slice(bytes);
}

pub fn parent_id(raw: u32) -> Option<u32> {
    (raw != 0).then_some(raw)
}
