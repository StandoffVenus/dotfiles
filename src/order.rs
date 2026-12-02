//! Fractional ordering keys: a block's position among its siblings is a
//! base-62 string, so reordering rewrites one row. The scheme is the
//! well-known midpoint construction; keys never end in '0'.

const DIGITS: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
const BASE: usize = 62;

fn digit(c: u8) -> usize {
    DIGITS.iter().position(|&d| d == c).expect("invalid order key digit")
}

fn midpoint(a: &str, b: Option<&str>) -> String {
    let (a, b_str) = (a.as_bytes(), b.map(str::as_bytes));
    if let Some(b) = b_str {
        // Skip the shared prefix (treating a as padded with '0's).
        let mut n = 0;
        while n < b.len() && a.get(n).copied().unwrap_or(b'0') == b[n] {
            n += 1;
        }
        if n > 0 {
            let a_rest = if n < a.len() { &a[n..] } else { &[][..] };
            let mut out = String::from_utf8(b[..n].to_vec()).unwrap();
            out.push_str(&midpoint(std::str::from_utf8(a_rest).unwrap(), Some(std::str::from_utf8(&b[n..]).unwrap())));
            return out;
        }
    }
    let da = a.first().map(|&c| digit(c)).unwrap_or(0);
    let db = b_str.map(|b| digit(b[0])).unwrap_or(BASE);
    if db - da > 1 {
        let mid = (da + db + 1) / 2;
        (DIGITS[mid] as char).to_string()
    } else if let Some(b) = b_str.filter(|b| b.len() > 1) {
        String::from_utf8(b[..1].to_vec()).unwrap()
    } else {
        let mut out = (DIGITS[da] as char).to_string();
        let rest = if a.len() > 1 { std::str::from_utf8(&a[1..]).unwrap() } else { "" };
        out.push_str(&midpoint(rest, None));
        out
    }
}

/// A key strictly between `a` and `b` (either end may be open).
pub fn key_between(a: Option<&str>, b: Option<&str>) -> String {
    if let (Some(a), Some(b)) = (a, b) {
        assert!(a < b, "key_between: {a:?} must sort before {b:?}");
    }
    midpoint(a.unwrap_or(""), b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appends_and_prepends() {
        let first = key_between(None, None);
        let after = key_between(Some(&first), None);
        let before = key_between(None, Some(&first));
        assert!(before < first && first < after);
    }

    #[test]
    fn repeated_inserts_stay_ordered() {
        // Deterministic pseudo-random insert positions.
        let mut keys: Vec<String> = vec![key_between(None, None)];
        let mut x: u64 = 0x2545F4914F6CDD1D;
        for _ in 0..2000 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let i = (x % (keys.len() as u64 + 1)) as usize;
            let a = if i == 0 { None } else { Some(keys[i - 1].as_str()) };
            let b = keys.get(i).map(String::as_str);
            let k = key_between(a, b);
            keys.insert(i, k);
        }
        assert!(keys.windows(2).all(|w| w[0] < w[1]), "keys not strictly increasing");
        assert!(keys.iter().all(|k| !k.ends_with('0')));
    }

    #[test]
    fn dense_insertion_in_one_gap() {
        let a = key_between(None, None);
        let mut hi = key_between(Some(&a), None);
        for _ in 0..200 {
            hi = key_between(Some(&a), Some(&hi));
            assert!(a < hi);
        }
    }
}
