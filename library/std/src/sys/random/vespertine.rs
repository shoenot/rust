pub fn fill_bytes(mut bytes: &mut [u8]) {
    while !bytes.is_empty() {
        let n = vsys::sys_get_random(bytes)
            .expect("GetRandom failed");

        assert!(n > 0 && n <= bytes.len());

        bytes = &mut bytes[n..];
    }
}
