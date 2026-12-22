//! 外挂 SRT 字幕解析与按时间查询（M2 支持同名字幕文件，UTF-8 文本）。

#[derive(Clone, Debug, PartialEq)]
pub struct SubtitleCue {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

/// 解析 SRT 文本；时间格式 `HH:MM:SS,mmm --> HH:MM:SS,mmm`。
pub fn parse_srt(content: &str) -> Vec<SubtitleCue> {
    let normalized = content.replace("\r\n", "\n").replace('\r', "\n");
    let mut cues = Vec::new();
    for block in normalized.split("\n\n") {
        let lines: Vec<&str> = block.lines().filter(|l| !l.trim().is_empty()).collect();
        if lines.is_empty() {
            continue;
        }
        let time_line = lines
            .iter()
            .position(|line| line.contains("-->"))
            .unwrap_or(0);
        let Some((start, end)) = lines.get(time_line).and_then(|line| parse_time_range(line))
        else {
            continue;
        };
        let text = lines[time_line + 1..].join("\n").trim().to_owned();
        if text.is_empty() {
            continue;
        }
        cues.push(SubtitleCue { start, end, text });
    }
    cues.sort_by(|a, b| a.start.total_cmp(&b.start));
    cues
}

fn parse_time_range(line: &str) -> Option<(f64, f64)> {
    let (left, right) = line.split_once("-->")?;
    let start = parse_timestamp(left.trim())?;
    let end_part = right.split_whitespace().next()?;
    let end = parse_timestamp(end_part.replace('.', ",").as_str())?;
    Some((start, end))
}

fn parse_timestamp(value: &str) -> Option<f64> {
    let cleaned = value.trim().replace(',', ".");
    let mut parts = cleaned.split(':');
    let hours: f64 = parts.next()?.parse().ok()?;
    let minutes: f64 = parts.next()?.parse().ok()?;
    let seconds: f64 = parts.next()?.parse().ok()?;
    Some(hours * 3600.0 + minutes * 60.0 + seconds)
}

/// 当前播放位置对应的字幕文本（不在任何字幕时间段内返回 `None`）。
pub fn cue_at(cues: &[SubtitleCue], at: f64) -> Option<&str> {
    cues.iter()
        .find(|cue| at >= cue.start && at <= cue.end)
        .map(|cue| cue.text.as_str())
}

/// 读取并解析外挂字幕文件（支持 UTF-8 与 UTF-8 BOM；无有效字幕时返回空列表）。
pub fn load_srt(path: &std::path::Path) -> Vec<SubtitleCue> {
    let Ok(bytes) = std::fs::read(path) else {
        return Vec::new();
    };
    let content = String::from_utf8_lossy(&bytes);
    let content = content.trim_start_matches('\u{feff}');
    parse_srt(content)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_basic_cues() {
        let cues = parse_srt("1\n00:00:01,000 --> 00:00:03,500\n第一句\n\n2\n00:00:04,000 --> 00:00:05,000\n第二句\n");
        assert_eq!(cues.len(), 2);
        assert_eq!(cues[0].start, 1.0);
        assert_eq!(cues[0].end, 3.5);
        assert_eq!(cue_at(&cues, 2.0), Some("第一句"));
        assert_eq!(cue_at(&cues, 3.8), None);
        assert_eq!(cue_at(&cues, 4.2), Some("第二句"));
    }
}
