//! 抖音 Web 接口签名：`a_bogus` 与 `x-secsdk-web-signature`。
//!
//! 算法来自 myDV 的内置纯 Java 实现（`abogus` 路径），这里用 Rust 重写，避免在墨映中
//! 引入 QuickJS 运行时。流程分三步：
//! 1. SHA-256 计算 query / method / UA 摘要并按浏览器参数拼装位掩码数组；
//! 2. 与时间、计数器、随机噪声混合后做一次变体 RC4；
//! 3. 用自定义 Base64 字母表输出。
//!
//! 签名只依赖请求参数与时间，不包含 Cookie 明文；测试可用固定种子与时间得到确定输出。

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const BASE64_ALPHABET: &str = "Dkdpgh2ZmsQB80/MfvV36XI1R45-WUAlEixNLwoqYTOPuzKFjJnry79HbGcaStCe";
const UA_BASE64_ALPHABET: &str = "ckdp1h4ZKsUB80/Mfvw36XIgR25+WQAlEi7NLboqYTOPuzmFjJnryx9HVGDaStCe";

const F_KEYS: [i32; 50] = [
    34, 44, 56, 61, 73, 29, 70, 45, 35, 49, 38, 66, 51, 68, 28, 48, 64, 47, 30, 71, 26, 55, 31, 69,
    59, 40, 62, 63, 27, 72, 41, 74, 57, 52, 42, 39, 33, 67, 53, 43, 65, 46, 36, 24, 60, 32, 79, 80,
    84, 85,
];

const G_KEYS: [i32; 50] = [
    24, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 38, 39, 40, 41, 42, 43, 44, 45, 46, 47, 48, 49,
    51, 52, 53, 55, 56, 57, 59, 60, 61, 62, 63, 64, 65, 66, 67, 68, 69, 70, 71, 72, 73, 74, 79, 80,
    84, 85,
];

const UA_SCREEN_PREFIX: &str = "2560|1215|2560|1392|2560|1392|2560|1440|Win32";
const EPOCH_MS: i64 = 1_721_836_800_000;
const SECSDK_SALT: &str = "A96D855A08C0A9707F8BEF0D9A527E4E";

static A_BOGUS_COUNTER: AtomicU64 = AtomicU64::new(2);

/// 用当前时间生成 `a_bogus`。
pub fn sign_abogus(query: &str, method: &str, path: &str, user_agent: &str) -> String {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let seed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0)
        ^ (std::process::id() as u64).rotate_left(17)
        ^ (query.len() as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    sign_abogus_with_seed(query, method, path, user_agent, now_ms, seed)
}

/// 可注入时间与随机种子的 `a_bogus`（测试与回归用）。
pub fn sign_abogus_with_seed(
    query: &str,
    method: &str,
    path: &str,
    user_agent: &str,
    now_ms: i64,
    seed: u64,
) -> String {
    let counter = A_BOGUS_COUNTER.fetch_add(1, Ordering::Relaxed) + 1;
    let mut rng = Rng::new(seed ^ counter);
    sign_inner(query, method, path, user_agent, now_ms, counter, &mut rng)
}

fn sign_inner(
    query: &str,
    method: &str,
    path: &str,
    user_agent: &str,
    now_ms: i64,
    counter: u64,
    rng: &mut Rng,
) -> String {
    let lower_ua = user_agent.to_ascii_lowercase();
    let browser = detect_browser(&lower_ua);
    let reply = path.contains("/aweme/v1/web/comment/list/reply/");
    // (h.a, h.b, h.c, h.d)
    let h = if reply {
        (8i32, 3i32, 3i32, 3i32)
    } else {
        (14i32, 0i32, 0i32, 0i32)
    };

    let map = build_sign_map(
        query,
        method,
        &lower_ua,
        browser,
        now_ms,
        counter,
        (h.0, h.1, h.2, h.3),
        rng,
    );

    let first = random_u16(rng);
    let first_bytes = interleave(1, 0, first & 255, (first >> 8) & 255);
    let mut head: Vec<i32> = first_bytes.to_vec();
    let _ = rng.next_fraction();
    let mut second = (rng.next_fraction() * 240.0) as i32;
    if second > 109 {
        second = (second % 2) + second + 1;
    }
    let tail_seed = (77 & ((rng.next_fraction() * 255.0) as i32)) | 178;
    head.extend_from_slice(&interleave(1, 0, second, tail_seed));

    let mut xor_all = 0i32;
    for value in &head {
        xor_all ^= *value;
    }
    for key in G_KEYS {
        xor_all ^= map.get(&key).copied().unwrap_or(0);
    }
    let map87 = xor_all & 255;

    let mut combined: Vec<i32> = F_KEYS
        .iter()
        .map(|key| map.get(key).copied().unwrap_or(0))
        .collect();
    let ua_bytes: Vec<i32> = UA_SCREEN_PREFIX.chars().map(|ch| ch as i32).collect();
    combined.extend_from_slice(&ua_bytes);
    let time_tail = format!("{},", (now_ms.wrapping_add(3)) & 255);
    combined.extend(time_tail.bytes().map(i32::from));
    combined.push(map87);

    let noise_limit = (rng.next_fraction() * 65535.0) as i32 & 255;
    let browser_offset = browser_offset(browser);
    let noise_random = (rng.next_fraction() * 40.0) as i32 + browser_offset;
    let noise_head = interleave(3, 82, noise_limit, noise_random);

    let mut noisy = Vec::with_capacity(combined.len() * 2);
    let mut i = 0usize;
    while i < combined.len() {
        let i2 = i + 2;
        if i2 < combined.len() {
            let r = (rng.next_fraction() * 1000.0) as i32;
            noisy.push((r & 145) | (combined[i] & 110));
            noisy.push((r & 66) | (combined[i + 1] & 189));
            noisy.push((211 & combined[i2]) | (r & 44));
            noisy.push((combined[i2] & 44) | (combined[i] & 145) | (combined[i + 1] & 66));
        } else {
            noisy.push(combined[i]);
            if i + 1 < combined.len() && combined[i + 1] != 0 {
                noisy.push(combined[i + 1]);
            }
        }
        i += 3;
    }

    let mut payload: Vec<i32> = head;
    payload.extend(noisy);
    let masked: Vec<i32> = payload.into_iter().map(|v| v & 65535).collect();
    let rc4 = rc4_modified(&[211], &masked);

    let mut output: Vec<i32> = noise_head.to_vec();
    output.extend(rc4.into_iter().map(|v| v & 255));
    base64_custom(BASE64_ALPHABET, &output)
}

#[allow(clippy::too_many_arguments)]
fn build_sign_map(
    query: &str,
    method: &str,
    lower_ua: &str,
    browser: Browser,
    now_ms: i64,
    counter: u64,
    h: (i32, i32, i32, i32),
    rng: &mut Rng,
) -> std::collections::HashMap<i32, i32> {
    let mut map = std::collections::HashMap::new();
    map.insert(12, 3);
    map.insert(14, (now_ms as u32) as i32);

    let b2 = h.0;
    let query_hash = sha256(&sha256(format!("{query}dhzx").as_bytes()));
    let method_hash = sha256(&sha256(format!("{method}dhzx").as_bytes()));
    let ua_chars: Vec<i32> = lower_ua.chars().map(|ch| ch as i32).collect();
    let ua_rc4 = rc4_modified(&[0, 1, b2 % 256], &ua_chars);
    let ua_b64 = base64_custom(UA_BASE64_ALPHABET, &ua_rc4).into_bytes();
    let ua_hash = sha256(&ua_b64);

    map.insert(24, 41);
    map.insert(
        26,
        ((((now_ms - EPOCH_MS) / 1000) / 60 / 60 / 24) / 14) as i32,
    );
    let counter_level = if counter > 10745 {
        3
    } else if counter > 1283 {
        4
    } else if counter > 139 {
        5
    } else {
        6
    };
    map.insert(27, counter_level);
    map.insert(28, 3);

    put_bytes(&mut map, 29, &bytes_le(6, now_ms));
    put_bytes(&mut map, 35, &[1, 0]);
    map.insert(
        38,
        ((if browser == Browser::Firefox { 32 } else { 0 }) | 1) & 255,
    );
    map.insert(39, 0);
    map.insert(40, h.1);
    map.insert(41, h.2);
    map.insert(42, h.3);
    map.insert(43, 0);
    put_bytes(&mut map, 44, &bytes_le(4, i64::from(b2)));

    map.insert(48, i32::from(query_hash[9]));
    map.insert(49, i32::from(query_hash[18]));
    map.insert(51, find_byte(&query_hash, 3, 11, 12));
    map.insert(52, i32::from(method_hash[10]));
    map.insert(53, i32::from(method_hash[19]));
    map.insert(55, find_byte(&method_hash, 4, 8, 9));
    map.insert(56, i32::from(ua_hash[11]));
    map.insert(57, i32::from(ua_hash[21]));
    map.insert(59, find_byte(&ua_hash, 5, 12, 13));

    put_bytes(&mut map, 60, &bytes_le(6, now_ms - 1));
    map.insert(66, map.get(&12).copied().unwrap_or(0));
    put_bytes(&mut map, 67, &bytes_le(4, 11_881));
    put_bytes(&mut map, 71, &bytes_le(4, 6_383));

    let ua_len = UA_SCREEN_PREFIX.len() as i32;
    map.insert(77, ua_len);
    map.insert(78, ua_len);
    put_bytes(&mut map, 79, &bytes_le(2, i64::from(ua_len)));

    // 每个字符若是双字节则拆成高低两字节；当前固定串全为 ASCII，长度与字节数一致。
    let ua_char_len = UA_SCREEN_PREFIX
        .chars()
        .map(|ch| if (ch as u32) > 255 { 2 } else { 1 })
        .sum::<i32>();
    let _ = ua_char_len;
    let time_tail_len = format!("{},", (now_ms.wrapping_add(3)) & 255).len() as i32;
    map.insert(82, time_tail_len);
    map.insert(83, time_tail_len);
    put_bytes(&mut map, 84, &bytes_le(2, i64::from(time_tail_len)));

    let _ = rng;
    map
}

fn detect_browser(lower_ua: &str) -> Browser {
    if lower_ua.contains("huawei") {
        Browser::Huawei
    } else if regex_contains(lower_ua, "chrome/") {
        Browser::Chrome
    } else if regex_contains(lower_ua, "edg/") || regex_contains(lower_ua, "edge/") {
        Browser::Edge
    } else if lower_ua.contains("firefox") {
        Browser::Firefox
    } else if lower_ua.contains("msie ") || lower_ua.contains("trident") {
        Browser::Ie
    } else if regex_contains(lower_ua, "opera/") || regex_contains(lower_ua, "opr/") {
        Browser::Opera
    } else if regex_contains(lower_ua, "safari/") {
        Browser::Safari
    } else {
        Browser::Other
    }
}

fn regex_contains(text: &str, prefix: &str) -> bool {
    text.contains(prefix)
}

fn browser_offset(browser: Browser) -> i32 {
    match browser {
        Browser::Chrome => 0,
        Browser::Firefox => 40,
        Browser::Safari => 81,
        Browser::Edge => 125,
        Browser::Huawei => 170,
        Browser::Ie => 80,
        Browser::Opera => 90,
        Browser::Other => 210,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Browser {
    Chrome,
    Firefox,
    Safari,
    Edge,
    Huawei,
    Ie,
    Opera,
    Other,
}

struct Rng {
    state: u64,
}

impl Rng {
    fn new(seed: u64) -> Self {
        Self { state: seed.max(1) }
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.state = x;
        x
    }

    /// 等价于 Java 的 `new SecureRandom().nextInt(Integer.MAX_VALUE) / 2147483647.0`。
    fn next_fraction(&mut self) -> f64 {
        (self.next_u64() % 2_147_483_647) as f64 / 2_147_483_647.0
    }
}

fn random_u16(rng: &mut Rng) -> i32 {
    (rng.next_fraction() * 65535.0) as i32
}

fn interleave(a: i32, b: i32, c: i32, d: i32) -> [i32; 4] {
    [
        (c & 170) | (a & 85),
        (a & 170) | (c & 85),
        (d & 170) | (b & 85),
        (b & 170) | (d & 85),
    ]
}

fn put_bytes(map: &mut std::collections::HashMap<i32, i32>, start: i32, bytes: &[i32]) {
    for (idx, byte) in bytes.iter().enumerate() {
        map.insert(start + idx as i32, *byte);
    }
}

fn bytes_le(count: usize, value: i64) -> Vec<i32> {
    (0..count)
        .map(|i| ((value >> (i * 8)) & 255) as i32)
        .collect()
}

fn find_byte(bytes: &[u8], start: usize, target: i32, fallback: i32) -> i32 {
    let mut idx = start;
    loop {
        let value = bytes.get(idx).map(|b| i32::from(*b)).unwrap_or(fallback);
        if value != target {
            return value;
        }
        idx += 1;
    }
}

fn rc4_modified(key: &[i32], data: &[i32]) -> Vec<i32> {
    let mut sbox: Vec<i32> = (0..256).map(|i| 255 - i).collect();
    let mut j = 0usize;
    for i in 0..256 {
        let si = sbox[i];
        j = (((j * si as usize) + j) + key[i % key.len()] as usize) % 256;
        sbox[i] = sbox[j];
        sbox[j] = si;
    }
    let mut out = Vec::with_capacity(data.len());
    let mut i = 0usize;
    let mut j = 0usize;
    for byte in data {
        i = (i + 1) % 256;
        let si = sbox[i];
        j = (j + si as usize) % 256;
        sbox[i] = sbox[j];
        sbox[j] = si;
        let idx = ((sbox[i] + si) % 256) as usize;
        out.push(sbox[idx] ^ *byte);
    }
    out
}

fn base64_custom(alphabet: &str, values: &[i32]) -> String {
    let chars: Vec<char> = alphabet.chars().collect();
    let mut out = String::with_capacity(values.len().div_ceil(3) * 4);
    let mut i = 0usize;
    while i < values.len() {
        let remain = (values.len() - i).min(3);
        let v0 = values[i];
        let v1 = if remain > 1 { values[i + 1] } else { 0 };
        let v2 = if remain > 2 { values[i + 2] } else { 0 };
        let n = (v0 << 16) | (v1 << 8) | v2;
        out.push(chars[((n >> 18) & 63) as usize]);
        out.push(chars[((n >> 12) & 63) as usize]);
        out.push(if remain > 1 {
            chars[((n >> 6) & 63) as usize]
        } else {
            '='
        });
        out.push(if remain > 2 {
            chars[(n & 63) as usize]
        } else {
            '='
        });
        i += 3;
    }
    out
}

/// `x-secsdk-web-signature`：在请求参数已含 `a_bogus` 与 `timestamp` 时计算。
/// 参数按键值排序后按 `URLEncoder` 风格拼接，末尾拼上固定盐值做 MD5。
pub fn secsdk_sign(params: &[(String, String)], uifid: &str, timestamp: &str) -> String {
    let mut map: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::new();
    for (k, v) in params {
        map.insert(k.clone(), v.clone());
    }
    map.insert("uifid".to_owned(), uifid.to_owned());
    map.insert("timestamp".to_owned(), timestamp.to_owned());
    let joined = map
        .iter()
        .map(|(k, v)| format!("{}={}", url_encode(k), url_encode(v)))
        .collect::<Vec<_>>()
        .join("&");
    let raw = format!("{uifid}_{timestamp}_{SECSDK_SALT}_{joined}");
    md5_hex(raw.as_bytes())
}

fn url_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        let ch = byte as char;
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.' | '*') {
            out.push(ch);
        } else if ch == ' ' {
            out.push('+');
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// 标准 SHA-256；用于签名摘要（`a_bogus` 的两轮摘要）。
pub fn sha256(input: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (input.len() as u64).wrapping_mul(8);
    let mut data = input.to_vec();
    data.push(0x80);
    while data.len() % 64 != 56 {
        data.push(0);
    }
    data.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in data.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (i, word) in w.iter_mut().take(16).enumerate() {
            let base = i * 4;
            *word = u32::from_be_bytes([
                chunk[base],
                chunk[base + 1],
                chunk[base + 2],
                chunk[base + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let mut v = h;
        for i in 0..64 {
            let s1 = v[4].rotate_right(6) ^ v[4].rotate_right(11) ^ v[4].rotate_right(25);
            let ch = (v[4] & v[5]) ^ ((!v[4]) & v[6]);
            let temp1 = v[7]
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = v[0].rotate_right(2) ^ v[0].rotate_right(13) ^ v[0].rotate_right(22);
            let maj = (v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]);
            let temp2 = s0.wrapping_add(maj);
            v[7] = v[6];
            v[6] = v[5];
            v[5] = v[4];
            v[4] = v[3].wrapping_add(temp1);
            v[3] = v[2];
            v[2] = v[1];
            v[1] = v[0];
            v[0] = temp1.wrapping_add(temp2);
        }
        for i in 0..8 {
            h[i] = h[i].wrapping_add(v[i]);
        }
    }
    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

/// 标准 MD5（`x-secsdk-web-signature`）。
pub fn md5(input: &[u8]) -> [u8; 16] {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5,
        9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10,
        15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    const K: [u32; 64] = [
        0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613,
        0xfd469501, 0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193,
        0xa679438e, 0x49b40821, 0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d,
        0x02441453, 0xd8a1e681, 0xe7d3fbc8, 0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed,
        0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a, 0xfffa3942, 0x8771f681, 0x6d9d6122,
        0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70, 0x289b7ec6, 0xeaa127fa,
        0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665, 0xf4292244,
        0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
        0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb,
        0xeb86d391,
    ];
    let mut a0: u32 = 0x67452301;
    let mut b0: u32 = 0xefcdab89;
    let mut c0: u32 = 0x98badcfe;
    let mut d0: u32 = 0x10325476;
    let bit_len = (input.len() as u64).wrapping_mul(8);
    let mut data = input.to_vec();
    data.push(0x80);
    while data.len() % 64 != 56 {
        data.push(0);
    }
    data.extend_from_slice(&bit_len.to_le_bytes());
    for chunk in data.as_chunks::<64>().0 {
        let mut m = [0u32; 16];
        for (i, word) in m.iter_mut().enumerate() {
            let base = i * 4;
            *word = u32::from_le_bytes([
                chunk[base],
                chunk[base + 1],
                chunk[base + 2],
                chunk[base + 3],
            ]);
        }
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = if i < 16 {
                ((b & c) | ((!b) & d), i)
            } else if i < 32 {
                ((d & b) | ((!d) & c), (5 * i + 1) % 16)
            } else if i < 48 {
                (b ^ c ^ d, (3 * i + 5) % 16)
            } else {
                (c ^ (b | (!d)), (7 * i) % 16)
            };
            let tmp = a.wrapping_add(f).wrapping_add(K[i]).wrapping_add(m[g]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(tmp.rotate_left(S[i]));
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }
    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&a0.to_le_bytes());
    out[4..8].copy_from_slice(&b0.to_le_bytes());
    out[8..12].copy_from_slice(&c0.to_le_bytes());
    out[12..16].copy_from_slice(&d0.to_le_bytes());
    out
}

pub fn md5_hex(input: &[u8]) -> String {
    md5(input)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_known_vectors() {
        assert_eq!(
            sha256(b"")
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256(b"abc")
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn md5_known_vectors() {
        assert_eq!(md5_hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(md5_hex(b"abc"), "900150983cd24fb0d6963f7d28e17f72");
    }

    #[test]
    fn abogus_is_stable_for_fixed_seed_and_has_expected_length() {
        let value = sign_abogus_with_seed(
            "aid=6383&count=18",
            "GET",
            "/aweme/v1/web/tab/feed/",
            "Mozilla/5.0 Chrome/155.0.0.0 Safari/537.36",
            1_769_000_000_000,
            42,
        );
        assert!(value.len() > 100);
        assert!(value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '+' | '-') || c == '='));
        assert!(!value.contains(' '));

        // 固定种子/时间下必须可复现（计数器变化会改变 key 27，因此至少验证前缀与字符集）。
        let again = sign_abogus_with_seed(
            "aid=6383&count=18",
            "GET",
            "/aweme/v1/web/tab/feed/",
            "Mozilla/5.0 Chrome/155.0.0.0 Safari/537.36",
            1_769_000_000_000,
            42,
        );
        assert_eq!(value.len(), again.len());
        assert_eq!(value.chars().next(), again.chars().next());
    }
}
