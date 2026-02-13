// RC4 cipher (for maskrom boot)

pub struct Rc4 {
    s: [u8; 256],
    i: u8,
    j: u8,
}

impl Rc4 {
    pub fn new(key: &[u8]) -> Self {
        let mut s = [0u8; 256];
        let mut k = [0u8; 256];
        #[allow(clippy::cast_possible_truncation)] // Safe: loop bound is 0..256, fits in u8
        for i in 0..256 {
            s[i] = i as u8;
            k[i] = key[i % key.len()];
        }
        let mut j: u8 = 0;
        for i in 0..256 {
            j = j.wrapping_add(s[i]).wrapping_add(k[i]);
            s.swap(i, j as usize);
        }
        Self { s, i: 0, j: 0 }
    }

    pub fn crypt(&mut self, buf: &mut [u8]) {
        for byte in buf.iter_mut() {
            self.i = self.i.wrapping_add(1);
            self.j = self.j.wrapping_add(self.s[self.i as usize]);
            self.s.swap(self.i as usize, self.j as usize);
            let k = self.s[self.s[self.i as usize].wrapping_add(self.s[self.j as usize]) as usize];
            *byte ^= k;
        }
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn test_rc4_encrypt_decrypt() {
        let key = [124, 78, 3, 4, 85, 5, 9, 7, 45, 44, 123, 56, 23, 13, 23, 17];
        let original = b"Hello, Rockchip!".to_vec();
        let mut data = original.clone();
        Rc4::new(&key).crypt(&mut data);
        assert_ne!(data, original);
        Rc4::new(&key).crypt(&mut data);
        assert_eq!(data, original);
    }
}
