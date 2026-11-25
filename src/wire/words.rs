use crate::model::{Channel, Code, Fault, Order, Result, Signedness, Word};

pub fn encode_word(word: Word, channel: Channel, order: Order, out: &mut [u8]) -> Result<()> {
    channel.validate_word(word)?;
    let size = usize::from(channel.width.bytes());
    if out.len() != size {
        return Err(Fault::new(Code::Layout, "output word has wrong length"));
    }
    let raw = word.value() as u64;
    match order {
        Order::Little => out.copy_from_slice(&raw.to_le_bytes()[..size]),
        Order::Big => out.copy_from_slice(&raw.to_be_bytes()[8 - size..]),
    }
    Ok(())
}

pub fn decode_word(bytes: &[u8], channel: Channel, order: Order) -> Result<Word> {
    let size = usize::from(channel.width.bytes());
    if bytes.len() != size {
        return Err(Fault::new(Code::Layout, "input word has wrong length"));
    }
    let mut padded = [0; 8];
    let raw = match order {
        Order::Little => {
            padded[..size].copy_from_slice(bytes);
            u64::from_le_bytes(padded)
        }
        Order::Big => {
            padded[8 - size..].copy_from_slice(bytes);
            u64::from_be_bytes(padded)
        }
    };
    let bits = u32::from(channel.width.bits());
    let negative = channel.signedness == Signedness::Signed && (raw >> (bits - 1)) == 1;
    let raw = i128::from(raw);
    Word::new(if negative {
        raw - (1_i128 << bits)
    } else {
        raw
    })
}
