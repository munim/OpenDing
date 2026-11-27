//! Base-62 ASCII lexicographical fractional indexing (lexorank) for deterministic
//! offline-first manual ordering.
//!
//! Keys use the strictly ASCII-ordered base-62 alphabet `0-9`, `A-Z`, `a-z` and never end
//! with `'0'` so a midpoint can always be generated between any two canonical keys without
//! hitting the `"a" < ? < "a0"` gap trap.

use crate::error::DomainError;
use crate::model::{OrderEntry, OrderKey, Timestamp};

/// Strictly ASCII-ordered base-62 alphabet (`'0' < '9' < 'A' < 'Z' < 'a' < 'z'`).
const ALPHABET: &[u8; 62] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
const BASE: u8 = 62;
const MID_DIGIT: u8 = 31; // 'V'
const HEAD_ANCHOR_DIGIT: u8 = 60; // 'y'
const TAIL_ANCHOR_DIGIT: u8 = 1; // '1'
const JITTER_LEN: usize = 5;

/// Default maximum key length before triggering rebalancing in an ordering context.
pub const DEFAULT_REBALANCE_THRESHOLD: usize = 64;

impl OrderKey {
    /// Returns `true` if every character in the key belongs to the ASCII base-62 alphabet.
    #[must_use]
    pub fn is_valid_base62(&self) -> bool {
        let bytes = self.as_str().as_bytes();
        !bytes.is_empty() && bytes.iter().all(|&b| char_to_digit(b).is_some())
    }

    /// Generates a deterministic, collision-resistant base-62 [`OrderKey`] strictly between
    /// `left` and `right` using `rng_seed` for offline midpoint jitter.
    ///
    /// # Panics
    ///
    /// Panics if either key contains non-base-62 characters, if `left >= right`, or if no
    /// base-62 string exists between `left` and `right` (e.g., an all-zero `right` key or a
    /// non-canonical trailing-`'0'` key immediately following `left`). Use [`Self::try_between`]
    /// for fallible validation.
    #[must_use]
    pub fn between(left: Option<&OrderKey>, right: Option<&OrderKey>, rng_seed: u64) -> Self {
        Self::try_between(left, right, rng_seed)
            .expect("OrderKey::between requires valid strictly ordered base-62 bounds")
    }

    /// Fallible version of [`Self::between`].
    pub fn try_between(
        left: Option<&OrderKey>,
        right: Option<&OrderKey>,
        rng_seed: u64,
    ) -> Result<Self, DomainError> {
        if let Some(l) = left
            && !l.is_valid_base62()
        {
            return Err(DomainError::InvalidInput(format!(
                "left order key contains non-base-62 characters: {}",
                l.as_str()
            )));
        }
        if let Some(r) = right
            && !r.is_valid_base62()
        {
            return Err(DomainError::InvalidInput(format!(
                "right order key contains non-base-62 characters: {}",
                r.as_str()
            )));
        }

        let mut out = Vec::with_capacity(16);

        match (left, right) {
            (None, None) => {
                out.push(digit_to_char(MID_DIGIT));
                push_jitter(&mut out, rng_seed);
            }
            (Some(l), None) => {
                let lb = l.as_str().as_bytes();
                let mut stepped = false;
                for &b in lb {
                    let d = char_to_digit(b).expect("validated base-62");
                    if d < BASE - 1 {
                        out.push(digit_to_char(d + 1));
                        push_jitter(&mut out, rng_seed);
                        stepped = true;
                        break;
                    }
                    out.push(digit_to_char(BASE - 1));
                }
                if !stepped {
                    out.push(digit_to_char(TAIL_ANCHOR_DIGIT));
                    push_jitter(&mut out, rng_seed);
                }
            }
            (None, Some(r)) => {
                let rb = r.as_str().as_bytes();
                let mut stepped = false;
                for &b in rb {
                    let d = char_to_digit(b).expect("validated base-62");
                    if d > 1 {
                        out.push(digit_to_char(d - 1));
                        push_jitter(&mut out, rng_seed);
                        stepped = true;
                        break;
                    }
                    if d == 1 {
                        out.push(digit_to_char(0));
                        out.push(digit_to_char(HEAD_ANCHOR_DIGIT));
                        push_jitter(&mut out, rng_seed);
                        stepped = true;
                        break;
                    }
                    out.push(digit_to_char(0));
                }
                if !stepped {
                    return Err(DomainError::InvalidInput(format!(
                        "cannot generate base-62 order key before all-zero key: {}",
                        r.as_str()
                    )));
                }
            }
            (Some(l), Some(r)) => {
                if l.as_str() >= r.as_str() {
                    return Err(DomainError::InvalidInput(format!(
                        "left order key '{}' must be strictly less than right order key '{}'",
                        l.as_str(),
                        r.as_str()
                    )));
                }

                let lb = l.as_str().as_bytes();
                let rb = r.as_str().as_bytes();
                let mut i = 0usize;

                loop {
                    if i >= rb.len() {
                        return Err(DomainError::InvalidInput(format!(
                            "no base-62 order key exists between '{}' and '{}'",
                            l.as_str(),
                            r.as_str()
                        )));
                    }

                    let ld = if i < lb.len() {
                        char_to_digit(lb[i]).expect("validated base-62")
                    } else {
                        0
                    };
                    let rd = char_to_digit(rb[i]).expect("validated base-62");

                    if ld == rd {
                        out.push(digit_to_char(ld));
                        i += 1;
                        continue;
                    }

                    if ld + 1 < rd {
                        let mid = ld + (rd - ld) / 2;
                        out.push(digit_to_char(mid));
                        push_jitter(&mut out, rng_seed);
                        break;
                    }

                    // ld + 1 == rd: emit ld so any suffix is strictly < r, then advance > l.
                    out.push(digit_to_char(ld));
                    let mut j = i + 1;
                    loop {
                        if j >= lb.len() {
                            out.push(digit_to_char(MID_DIGIT));
                            push_jitter(&mut out, rng_seed);
                            break;
                        }
                        let d = char_to_digit(lb[j]).expect("validated base-62");
                        if d < BASE - 1 {
                            let mid = d + (BASE - d) / 2;
                            out.push(digit_to_char(mid));
                            push_jitter(&mut out, rng_seed);
                            break;
                        }
                        out.push(digit_to_char(BASE - 1));
                        j += 1;
                    }
                    break;
                }
            }
        }

        let key = String::from_utf8(out).expect("base-62 alphabet is pure ASCII");
        Self::new(key)
    }
}

/// Returns `true` if any key in `keys` exceeds `max_len` bytes and the context should be rebalanced.
#[must_use]
pub fn needs_rebalance<'a>(keys: impl IntoIterator<Item = &'a OrderKey>, max_len: usize) -> bool {
    keys.into_iter().any(|k| k.as_str().len() > max_len)
}

/// Generates `count` compact, strictly ascending, evenly spread canonical base-62 [`OrderKey`]s.
///
/// Each key carries a deterministic non-`'0'` trailing digit derived from `rng_seed` so keys
/// never end in `'0'` and leave ample room for future inserts between adjacent elements.
#[must_use]
pub fn rebalance_keys(count: usize, rng_seed: u64) -> Vec<OrderKey> {
    if count == 0 {
        return Vec::new();
    }

    let target_space = (count as u128 + 1).saturating_mul(4);
    let mut width: u32 = 2;
    let mut capacity: u128 = u128::from(BASE) * u128::from(BASE);
    while capacity < target_space {
        width += 1;
        capacity = capacity.saturating_mul(u128::from(BASE));
    }

    let step = capacity / (count as u128 + 1);
    let mut keys = Vec::with_capacity(count);
    let mut digits = vec![0u8; width as usize + 1];

    for i in 0..count {
        let mut val = (i as u128 + 1) * step;
        for slot in (0..width as usize).rev() {
            let d = (val % u128::from(BASE)) as u8;
            digits[slot] = digit_to_char(d);
            val /= u128::from(BASE);
        }
        // Final digit in 1..=61 guarantees no trailing '0'.
        let mixed = splitmix64(rng_seed ^ (i as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let tail_digit = 1 + (mixed % u64::from(BASE - 1)) as u8;
        digits[width as usize] = digit_to_char(tail_digit);

        let raw = String::from_utf8(digits.clone()).expect("base-62 alphabet is pure ASCII");
        keys.push(OrderKey::new(raw).expect("non-empty rebalanced key"));
    }

    keys
}

/// Sorts `entries` by their current `(position, item_id)` order and reassigns compact,
/// evenly spread [`OrderKey`]s stamped with `now`.
pub fn rebalance_order_entries(entries: &mut [OrderEntry], now: Timestamp, rng_seed: u64) {
    entries.sort_by(|a, b| {
        a.position
            .cmp(&b.position)
            .then_with(|| a.item_id.cmp(&b.item_id))
    });
    let fresh_keys = rebalance_keys(entries.len(), rng_seed);
    for (entry, key) in entries.iter_mut().zip(fresh_keys) {
        entry.position = key;
        entry.updated_at = now;
    }
}

#[inline]
const fn char_to_digit(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'A'..=b'Z' => Some(10 + (b - b'A')),
        b'a'..=b'z' => Some(36 + (b - b'a')),
        _ => None,
    }
}

#[inline]
const fn digit_to_char(d: u8) -> u8 {
    ALPHABET[d as usize]
}

#[inline]
const fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = x;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn push_jitter(out: &mut Vec<u8>, seed: u64) {
    let mut state = splitmix64(seed);
    for idx in 0..JITTER_LEN {
        if idx == 3 {
            state = splitmix64(state);
        }
        let digit = if idx + 1 == JITTER_LEN {
            // Final digit is in 1..=61 so keys never end in '0'.
            1 + (state % u64::from(BASE - 1)) as u8
        } else {
            (state % u64::from(BASE)) as u8
        };
        state /= u64::from(BASE);
        out.push(digit_to_char(digit));
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use uuid::Uuid;

    use super::*;
    use crate::model::OrderContext;

    #[test]
    fn order_between_basic_head_tail_middle() {
        let first = OrderKey::between(None, None, 1);
        assert!(first.is_valid_base62());
        assert!(!first.as_str().ends_with('0'));

        let before = OrderKey::between(None, Some(&first), 2);
        assert!(before < first);
        assert!(!before.as_str().ends_with('0'));

        let after = OrderKey::between(Some(&first), None, 3);
        assert!(first < after);
        assert!(!after.as_str().ends_with('0'));

        let mid = OrderKey::between(Some(&before), Some(&first), 4);
        assert!(before < mid && mid < first);
        assert!(!mid.as_str().ends_with('0'));
    }

    #[test]
    fn order_concurrent_same_gap_inserts_do_not_collide() {
        let left = OrderKey::new("a1").unwrap();
        let right = OrderKey::new("a2").unwrap();
        let mut seen = HashSet::new();

        for device_seed in 0..500u64 {
            let key = OrderKey::between(Some(&left), Some(&right), device_seed);
            assert!(left < key && key < right);
            assert!(key.is_valid_base62());
            assert!(!key.as_str().ends_with('0'));
            assert!(
                seen.insert(key),
                "concurrent jitter collision at seed {device_seed}"
            );
        }
        assert_eq!(seen.len(), 500);
    }

    #[test]
    fn order_deterministic_for_same_seed() {
        let left = OrderKey::new("M1").unwrap();
        let right = OrderKey::new("N9").unwrap();
        let a = OrderKey::between(Some(&left), Some(&right), 42);
        let b = OrderKey::between(Some(&left), Some(&right), 42);
        assert_eq!(a, b);
    }

    #[test]
    fn order_try_between_rejects_invalid_bounds() {
        let a = OrderKey::new("a1").unwrap();
        let b = OrderKey::new("a1").unwrap();
        let zero = OrderKey::new("0").unwrap();
        let bad_chars = OrderKey::new("a-1").unwrap();
        let trailing_zero_trap_left = OrderKey::new("a").unwrap();
        let trailing_zero_trap_right = OrderKey::new("a0").unwrap();

        assert!(OrderKey::try_between(Some(&a), Some(&b), 1).is_err());
        assert!(OrderKey::try_between(Some(&OrderKey::new("b").unwrap()), Some(&a), 1).is_err());
        assert!(OrderKey::try_between(None, Some(&zero), 1).is_err());
        assert!(OrderKey::try_between(Some(&bad_chars), None, 1).is_err());
        assert!(
            OrderKey::try_between(
                Some(&trailing_zero_trap_left),
                Some(&trailing_zero_trap_right),
                1
            )
            .is_err()
        );
    }

    #[test]
    fn order_adjacent_prefix_and_z_edge_cases() {
        let cases = [
            ("a", "b"),
            ("a", "a01"),
            ("az", "b"),
            ("azzz", "b"),
            ("01", "02"),
            ("0001", "0002"),
        ];
        for (idx, (l_raw, r_raw)) in cases.iter().enumerate() {
            let l = OrderKey::new(*l_raw).unwrap();
            let r = OrderKey::new(*r_raw).unwrap();
            let m = OrderKey::between(Some(&l), Some(&r), idx as u64 + 7);
            assert!(
                l < m && m < r,
                "failed strict ordering for ({l_raw}, {r_raw}) -> {m}"
            );
            assert!(!m.as_str().ends_with('0'));
        }

        // Tail after all-'z' keys and head before '01' / '1' keys.
        let zzz = OrderKey::new("zzz").unwrap();
        let after_zzz = OrderKey::between(Some(&zzz), None, 99);
        assert!(zzz < after_zzz);

        let one = OrderKey::new("1").unwrap();
        let before_one = OrderKey::between(None, Some(&one), 100);
        assert!(before_one < one);
        assert!(!before_one.as_str().ends_with('0'));
    }

    #[test]
    fn order_property_1500_random_head_tail_middle_insertions_zero_collisions() {
        let mut keys: Vec<OrderKey> = Vec::with_capacity(1_500);
        let mut seen: HashSet<OrderKey> = HashSet::with_capacity(1_500);
        let mut prng: u64 = 0xDEAD_BEEF_CAFE_BABEu64;

        let next_u64 = |state: &mut u64| -> u64 {
            *state = splitmix64(*state);
            *state
        };

        for step in 0..1_500usize {
            let seed = next_u64(&mut prng);
            let mode = next_u64(&mut prng) % 4;
            let insert_idx = if keys.is_empty() {
                0
            } else {
                match mode {
                    0 => 0,                                                 // head
                    1 => keys.len(),                                        // tail
                    2 => keys.len() / 2,                                    // exact middle stress
                    _ => (next_u64(&mut prng) as usize) % (keys.len() + 1), // random slot
                }
            };

            let left = insert_idx.checked_sub(1).map(|i| &keys[i]);
            let right = keys.get(insert_idx);
            let new_key = OrderKey::between(left, right, seed);

            assert!(new_key.is_valid_base62());
            assert!(!new_key.as_str().ends_with('0'));
            if let Some(l) = left {
                assert!(l < &new_key, "step {step}: left '{l}' not < '{new_key}'");
            }
            if let Some(r) = right {
                assert!(&new_key < r, "step {step}: '{new_key}' not < right '{r}'");
            }
            assert!(
                seen.insert(new_key.clone()),
                "step {step}: duplicate order key collision '{new_key}'"
            );
            keys.insert(insert_idx, new_key);
        }

        assert_eq!(keys.len(), 1_500);
        assert_eq!(seen.len(), 1_500);
        for window in keys.windows(2) {
            assert!(
                window[0] < window[1],
                "ordering violated: '{}' >= '{}'",
                window[0],
                window[1]
            );
        }
    }

    #[test]
    fn order_rebalance_compacts_long_keys_preserving_order() {
        // Force deep key growth by repeatedly inserting between the same first two keys.
        let mut keys = vec![
            OrderKey::between(None, None, 1),
            OrderKey::between(None, None, 2),
        ];
        keys.sort();
        for i in 0..500u64 {
            let mid = OrderKey::between(Some(&keys[0]), Some(&keys[1]), i + 10);
            keys.insert(1, mid);
        }

        assert!(needs_rebalance(&keys, DEFAULT_REBALANCE_THRESHOLD));

        let mut entries: Vec<OrderEntry> = keys
            .into_iter()
            .enumerate()
            .map(|(idx, position)| OrderEntry {
                context: OrderContext::Inbox,
                item_id: Uuid::from_u128(idx as u128 + 1),
                position,
                updated_at: Timestamp::from_millis(1_000),
            })
            .collect();

        let original_ids: Vec<Uuid> = entries.iter().map(|e| e.item_id).collect();
        rebalance_order_entries(&mut entries, Timestamp::from_millis(2_000), 777);

        let rebalanced_ids: Vec<Uuid> = entries.iter().map(|e| e.item_id).collect();
        assert_eq!(rebalanced_ids, original_ids);

        let rebalanced_keys: Vec<&OrderKey> = entries.iter().map(|e| &e.position).collect();
        assert!(!needs_rebalance(rebalanced_keys.iter().copied(), 8));

        for window in entries.windows(2) {
            assert!(window[0].position < window[1].position);
            assert!(!window[0].position.as_str().ends_with('0'));
        }
        assert!(!entries.last().unwrap().position.as_str().ends_with('0'));
        assert!(
            entries
                .iter()
                .all(|e| e.updated_at == Timestamp::from_millis(2_000))
        );
    }

    #[test]
    fn order_concurrent_same_bounds_distinct_seeds_across_all_shapes() {
        let z = OrderKey::new("z").unwrap();
        let one = OrderKey::new("1").unwrap();
        let a = OrderKey::new("a").unwrap();
        let a01 = OrderKey::new("a01").unwrap();
        let azzz = OrderKey::new("azzz").unwrap();
        let b = OrderKey::new("b").unwrap();

        let bound_cases: [(Option<&OrderKey>, Option<&OrderKey>); 5] = [
            (None, None),
            (Some(&z), None),
            (None, Some(&one)),
            (Some(&a), Some(&a01)),
            (Some(&azzz), Some(&b)),
        ];

        for (case_idx, (left, right)) in bound_cases.iter().enumerate() {
            let mut seen = HashSet::with_capacity(100);
            for seed in 0..100u64 {
                let key = OrderKey::between(*left, *right, (case_idx as u64) * 1_000 + seed);
                assert!(key.is_valid_base62());
                assert!(!key.as_str().ends_with('0'));
                if let Some(l) = left {
                    assert!(**l < key, "case {case_idx} seed {seed}: {l} not < {key}");
                }
                if let Some(r) = right {
                    assert!(key < **r, "case {case_idx} seed {seed}: {key} not < {r}");
                }
                assert!(
                    seen.insert(key),
                    "case {case_idx} seed {seed}: duplicate concurrent key"
                );
            }
            assert_eq!(seen.len(), 100);
        }
    }

    #[test]
    fn order_rebalance_edge_cases_empty_single_duplicates_and_subsequent_inserts() {
        // Invalid right bounds & multi-zero traps.
        let bad_right = OrderKey::new("a_1").unwrap();
        let zeros = OrderKey::new("000").unwrap();
        let a = OrderKey::new("a").unwrap();
        let a00 = OrderKey::new("a00").unwrap();
        assert!(OrderKey::try_between(None, Some(&bad_right), 1).is_err());
        assert!(OrderKey::try_between(None, Some(&zeros), 1).is_err());
        assert!(OrderKey::try_between(Some(&a), Some(&a00), 1).is_err());

        // Empty and single-item rebalance.
        assert!(rebalance_keys(0, 1).is_empty());
        let mut empty_entries: Vec<OrderEntry> = Vec::new();
        rebalance_order_entries(&mut empty_entries, Timestamp::from_millis(100), 1);
        assert!(empty_entries.is_empty());

        let single = rebalance_keys(1, 42);
        assert_eq!(single.len(), 1);
        assert!(single[0].is_valid_base62());
        assert!(!single[0].as_str().ends_with('0'));

        // Duplicate existing positions tie-break deterministically by item_id and allow future inserts.
        let id_lo = Uuid::from_u128(1);
        let id_hi = Uuid::from_u128(2);
        let id_after = Uuid::from_u128(3);
        let mut entries = vec![
            OrderEntry {
                context: OrderContext::Inbox,
                item_id: id_hi,
                position: OrderKey::new("V1").unwrap(),
                updated_at: Timestamp::from_millis(10),
            },
            OrderEntry {
                context: OrderContext::Inbox,
                item_id: id_after,
                position: OrderKey::new("W1").unwrap(),
                updated_at: Timestamp::from_millis(10),
            },
            OrderEntry {
                context: OrderContext::Inbox,
                item_id: id_lo,
                position: OrderKey::new("V1").unwrap(),
                updated_at: Timestamp::from_millis(10),
            },
        ];
        rebalance_order_entries(&mut entries, Timestamp::from_millis(20), 99);
        assert_eq!(
            entries.iter().map(|e| e.item_id).collect::<Vec<_>>(),
            vec![id_lo, id_hi, id_after]
        );
        for pair in entries.windows(2) {
            assert!(pair[0].position < pair[1].position);
            let between = OrderKey::between(Some(&pair[0].position), Some(&pair[1].position), 7);
            assert!(pair[0].position < between && between < pair[1].position);
            assert!(!between.as_str().ends_with('0'));
        }
        let before_first = OrderKey::between(None, Some(&entries[0].position), 8);
        assert!(before_first < entries[0].position);
        let after_last = OrderKey::between(Some(&entries.last().unwrap().position), None, 9);
        assert!(entries.last().unwrap().position < after_last);
    }
}
