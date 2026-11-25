const fn table() -> [u32; 256] {
    let mut entries = [0; 256];
    let mut index = 0;
    while index < entries.len() {
        let mut code = index as u32;
        let mut bit = 0;
        while bit < 8 {
            code = if code & 1 == 0 {
                code >> 1
            } else {
                (code >> 1) ^ 0xedb8_8320
            };
            bit += 1;
        }
        entries[index] = code;
        index += 1;
    }
    entries
}

const TABLE: [u32; 256] = table();

#[derive(Clone, Copy, Debug)]
pub struct Crc32(u32);

impl Default for Crc32 {
    fn default() -> Self {
        Self(u32::MAX)
    }
}

impl Crc32 {
    pub fn update(&mut self, bytes: &[u8]) {
        for value in bytes {
            self.0 = TABLE[((self.0 ^ u32::from(*value)) & 0xff) as usize] ^ (self.0 >> 8);
        }
    }

    pub const fn finish(self) -> u32 {
        !self.0
    }

    pub fn digest(bytes: &[u8]) -> u32 {
        let mut state = Self::default();
        state.update(bytes);
        state.finish()
    }
}
