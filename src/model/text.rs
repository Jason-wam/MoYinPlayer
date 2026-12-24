//! 标题与弹幕文本规整：把 B 站 / 抖音常见的装饰性 Unicode 字符折叠成通用字符，
//! 避免随包字体缺字时在界面中显示为方块乱码（如粗体「𝐈𝐌𝐀𝐗」、全角字母等）。

/// 规整用于界面显示的标题文本。
///
/// 目前处理：
/// - Unicode 数学字母数字符号（粗体 / 斜体 / 花体 / 双线体 / 等宽体等）→ ASCII；
/// - 常见字母式符号（如 ℎ ℬ ℝ）→ ASCII；
/// - 全角 ASCII 与全角空格 → 半角；
/// - 零宽字符与变体选择符直接移除。
pub fn normalize_display_text(raw: &str) -> String {
    if raw.is_ascii() {
        return raw.to_owned();
    }
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        let code = ch as u32;
        match code {
            // 零宽连接 / 变体选择符等不可见格式字符
            0x200B..=0x200F | 0x202A..=0x202E | 0x2060..=0x206F | 0xFE00..=0xFE0F | 0xFEFF => {
                continue;
            }
            // 全角 ASCII 与全角空格
            0x3000 => out.push(' '),
            0xFF10..=0xFF19 | 0xFF21..=0xFF3A | 0xFF41..=0xFF5A => {
                out.push(char::from_u32(code - 0xFEE0).unwrap_or(ch));
            }
            _ => {
                if let Some(ascii) = fold_mathematical_alphanumeric(code) {
                    out.push(ascii);
                } else if let Some(ascii) = fold_letterlike(code) {
                    out.push(ascii);
                } else {
                    out.push(ch);
                }
            }
        }
    }
    out
}

fn fold_mathematical_alphanumeric(code: u32) -> Option<char> {
    // (起始码位, 结束码位, ASCII 起始字符)
    const RANGES: &[(u32, u32, char)] = &[
        (0x1D400, 0x1D419, 'A'),
        (0x1D41A, 0x1D433, 'a'),
        (0x1D434, 0x1D44D, 'A'),
        (0x1D44E, 0x1D467, 'a'),
        (0x1D468, 0x1D481, 'A'),
        (0x1D482, 0x1D49B, 'a'),
        (0x1D49C, 0x1D4B5, 'A'),
        (0x1D4B6, 0x1D4CF, 'a'),
        (0x1D4D0, 0x1D4E9, 'A'),
        (0x1D4EA, 0x1D503, 'a'),
        (0x1D504, 0x1D51D, 'A'),
        (0x1D51E, 0x1D537, 'a'),
        (0x1D538, 0x1D551, 'A'),
        (0x1D552, 0x1D56B, 'a'),
        (0x1D56C, 0x1D585, 'A'),
        (0x1D586, 0x1D59F, 'a'),
        (0x1D5A0, 0x1D5B9, 'A'),
        (0x1D5BA, 0x1D5D3, 'a'),
        (0x1D5D4, 0x1D5ED, 'A'),
        (0x1D5EE, 0x1D607, 'a'),
        (0x1D608, 0x1D621, 'A'),
        (0x1D622, 0x1D63B, 'a'),
        (0x1D63C, 0x1D655, 'A'),
        (0x1D656, 0x1D66F, 'a'),
        (0x1D670, 0x1D689, 'A'),
        (0x1D68A, 0x1D6A3, 'a'),
        (0x1D7CE, 0x1D7D7, '0'),
        (0x1D7D8, 0x1D7E1, '0'),
        (0x1D7E2, 0x1D7EB, '0'),
        (0x1D7EC, 0x1D7F5, '0'),
        (0x1D7F6, 0x1D7FF, '0'),
    ];
    for &(start, end, base) in RANGES {
        if (start..=end).contains(&code) {
            return char::from_u32(base as u32 + (code - start));
        }
    }
    None
}

fn fold_letterlike(code: u32) -> Option<char> {
    let folded = match code {
        0x2102 => 'C',
        0x210A => 'g',
        0x210B..=0x210D => 'H',
        0x210E => 'h',
        0x2110 | 0x2111 => 'I',
        0x2112 | 0x2113 => 'L',
        0x2115 => 'N',
        0x2119 => 'P',
        0x211A => 'Q',
        0x211B..=0x211D => 'R',
        0x2124 => 'Z',
        0x2128 => 'Z',
        0x212C => 'B',
        0x212F => 'e',
        0x2130 | 0x2131 => 'E',
        0x2133 => 'M',
        0x2134 => 'o',
        _ => return None,
    };
    Some(folded)
}

#[cfg(test)]
mod tests {
    use super::normalize_display_text;

    #[test]
    fn folds_styled_and_fullwidth_letters() {
        let raw = "𝐈𝐌𝐀𝐗画幅 《雷神4：爱与雷霆》𝟒𝐊 𝐇𝐃𝐑 中英字幕";
        assert_eq!(
            normalize_display_text(raw),
            "IMAX画幅 《雷神4：爱与雷霆》4K HDR 中英字幕"
        );
        assert_eq!(normalize_display_text("ＡＢＣ１２３　测试"), "ABC123 测试");
        assert_eq!(normalize_display_text("ℝ𝓸𝓼𝓮"), "Rose");
    }

    #[test]
    fn drops_invisible_format_characters_and_keeps_plain_text() {
        assert_eq!(
            normalize_display_text("正\u{200b}常\u{fe0f}文本"),
            "正常文本"
        );
        assert_eq!(
            normalize_display_text("NIGHT FLIGHT 2024"),
            "NIGHT FLIGHT 2024"
        );
    }
}
