//! 弹幕数据解码：Bilibili `seg.so` protobuf 分段与本地外挂 XML 弹幕。
//!
//! 接口返回的是未压缩的 `DmSegMobileReply`：
//! ```text
//! message DmSegMobileReply { repeated DanmakuElem elems = 1; }
//! message DanmakuElem {
//!   int64 id = 1; int32 progress = 2; int32 mode = 3; int32 fontsize = 4;
//!   uint32 color = 5; string midHash = 6; string content = 7; int64 ctime = 8;
//!   int32 weight = 9; string action = 10; int32 pool = 11; string idStr = 12;
//!   int32 attr = 13;
//! }
//! ```
//! 这里只解析显示所需字段，避免为单一接口引入 protobuf 依赖。

use std::fs;
use std::path::{Path, PathBuf};

use crate::model::danmaku::DanmakuItem;

const MAX_ITEM_TEXT_CHARS: usize = 300;

/// 解析一个 `seg.so` 响应体，返回按时间排序的弹幕列表。
pub fn parse_seg_reply(data: &[u8]) -> Result<Vec<DanmakuItem>, String> {
    let mut pos = 0usize;
    let mut items = Vec::new();
    while pos < data.len() {
        let key = take_varint(data, &mut pos)?;
        let field = key >> 3;
        let wire = (key & 0x07) as u8;
        if field == 1 && wire == 2 {
            let elem = take_bytes(data, &mut pos)?;
            if let Some(item) = parse_elem(elem)? {
                items.push(item);
            }
        } else {
            skip_field(data, &mut pos, wire)?;
        }
    }
    items.sort_by_key(|item| item.time_ms);
    Ok(items)
}

fn parse_elem(data: &[u8]) -> Result<Option<DanmakuItem>, String> {
    let mut pos = 0usize;
    let mut time_ms: u32 = 0;
    let mut mode: u8 = 1;
    let mut size: u8 = 25;
    let mut color: u32 = 0x00FF_FFFF;
    let mut text = String::new();
    while pos < data.len() {
        let key = take_varint(data, &mut pos)?;
        let field = key >> 3;
        let wire = (key & 0x07) as u8;
        match field {
            1 | 2 | 3 | 4 | 5 | 8 | 9 | 10 | 11 | 13 => {
                if wire != 0 {
                    return Err(format!("弹幕字段 {field} 的 wire type 异常：{wire}"));
                }
                let value = take_varint(data, &mut pos)?;
                match field {
                    2 => time_ms = value.min(u32::MAX as u64) as u32,
                    3 => mode = value.min(u8::MAX as u64) as u8,
                    4 => size = value.min(u8::MAX as u64) as u8,
                    5 => color = (value & 0x00FF_FFFF) as u32,
                    _ => {}
                }
            }
            6 | 7 | 12 => {
                if wire != 2 {
                    return Err(format!("弹幕字段 {field} 的 wire type 异常：{wire}"));
                }
                let bytes = take_bytes(data, &mut pos)?;
                if field == 7 {
                    text = String::from_utf8_lossy(bytes).into_owned();
                }
            }
            _ => skip_field(data, &mut pos, wire)?,
        }
    }
    let text = sanitize_text(&text);
    if text.is_empty() {
        return Ok(None);
    }
    Ok(Some(DanmakuItem {
        time_ms,
        mode,
        size,
        color,
        text,
    }))
}

/// 解析 Bilibili 风格的 XML 弹幕文件内容（`<i><d p="时间,模式,字号,颜色,...">文本</d></i>`）。
pub fn parse_xml(input: &str) -> Result<Vec<DanmakuItem>, String> {
    let raw = input.strip_prefix('\u{feff}').unwrap_or(input);
    let mut items = Vec::new();
    let mut search = 0usize;
    while let Some(rel) = raw[search..].find("<d") {
        let start = search + rel;
        let after = &raw[start + 2..];
        if !after.chars().next().is_some_and(|ch| ch.is_whitespace()) {
            search = start + 2;
            continue;
        }
        let tag_end = scan_tag_end(after).ok_or_else(|| "弹幕 XML 的 <d> 标签未闭合".to_owned())?;
        let tag = &after[..tag_end];
        let content_start = start + 2 + tag_end + 1;
        if tag.trim_end().ends_with('/') {
            search = content_start;
            continue;
        }
        let close_rel = raw[content_start..]
            .find("</d>")
            .ok_or_else(|| "弹幕 XML 的 </d> 结束标签缺失".to_owned())?;
        let content = &raw[content_start..content_start + close_rel];
        search = content_start + close_rel + 4;
        let Some(p) = extract_attr(tag, "p") else {
            continue;
        };
        let Some((time_ms, mode, size, color)) = parse_p_attr(&p) else {
            continue;
        };
        let text = parse_xml_text(content);
        if text.is_empty() {
            continue;
        }
        items.push(DanmakuItem {
            time_ms,
            mode,
            size,
            color,
            text,
        });
    }
    if items.is_empty() && !raw.contains("<i") {
        return Err("不是有效的弹幕 XML：未找到 <i> 根节点".to_owned());
    }
    items.sort_by_key(|item| item.time_ms);
    Ok(items)
}

/// 读取外挂 XML 弹幕文件。
pub fn load_xml_file(path: &Path) -> Result<Vec<DanmakuItem>, String> {
    let bytes = fs::read(path).map_err(|err| format!("无法读取 {}：{err}", path.display()))?;
    let text = String::from_utf8_lossy(&bytes);
    parse_xml(&text).map_err(|err| format!("{}：{err}", path.display()))
}

/// 查找与本地视频同目录同名的外挂 XML 弹幕：
/// 优先 `<片名>.xml`，其次 `<片名>.danmaku.xml`（扩展名与片名匹配不区分大小写）。
pub fn find_external_danmaku(video_path: &Path) -> Option<PathBuf> {
    if crate::media::source::is_remote_url(&video_path.to_string_lossy()) {
        return None;
    }
    let stem = video_path.file_stem()?.to_str()?.to_owned();
    let dir = video_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let plain = format!("{stem}.xml").to_lowercase();
    let tagged = format!("{stem}.danmaku.xml").to_lowercase();
    let mut found: Option<(u8, PathBuf)> = None;
    for entry in fs::read_dir(dir).ok()?.flatten() {
        let file_type = entry.file_type().ok()?;
        if !file_type.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_lowercase();
        let rank = if name == plain {
            0
        } else if name == tagged {
            1
        } else {
            continue;
        };
        let path = entry.path();
        if found.as_ref().is_none_or(|(best, _)| rank < *best) {
            found = Some((rank, path));
        }
    }
    found.map(|(_, path)| path)
}

fn scan_tag_end(text: &str) -> Option<usize> {
    let mut quote: Option<char> = None;
    for (idx, ch) in text.char_indices() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => {}
            None if ch == '"' || ch == '\'' => quote = Some(ch),
            None if ch == '>' => return Some(idx),
            None => {}
        }
    }
    None
}

fn extract_attr(tag: &str, key: &str) -> Option<String> {
    let bytes = tag.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let name_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'/'
        {
            i += 1;
        }
        if i == name_start {
            i += 1;
            continue;
        }
        let name = &tag[name_start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            continue;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let value = if bytes[i] == b'"' || bytes[i] == b'\'' {
            let quote = bytes[i];
            i += 1;
            let start = i;
            while i < bytes.len() && bytes[i] != quote {
                i += 1;
            }
            let value = &tag[start..i];
            if i < bytes.len() {
                i += 1;
            }
            value
        } else {
            let start = i;
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'/' {
                i += 1;
            }
            &tag[start..i]
        };
        if name == key {
            return Some(value.to_owned());
        }
    }
    None
}

fn parse_p_attr(p: &str) -> Option<(u32, u8, u8, u32)> {
    let parts: Vec<&str> = p.split(',').collect();
    if parts.len() < 4 {
        return None;
    }
    let secs: f64 = parts[0].trim().parse().ok()?;
    if !secs.is_finite() || secs < 0.0 {
        return None;
    }
    let time_ms = (secs * 1000.0).round().clamp(0.0, f64::from(u32::MAX)) as u32;
    let mode = parts[1].trim().parse::<u32>().ok()?.min(255) as u8;
    let size = parts[2]
        .trim()
        .parse::<u32>()
        .ok()
        .map(|value| value.clamp(12, 36) as u8)
        .unwrap_or(25);
    let color_raw = parts[3].trim();
    let color_num = if let Some(hex) = color_raw
        .strip_prefix("0x")
        .or_else(|| color_raw.strip_prefix("0X"))
    {
        u32::from_str_radix(hex, 16).ok()?
    } else {
        color_raw.parse::<u32>().ok()?
    };
    Some((time_ms, mode, size, color_num & 0x00FF_FFFF))
}

fn decode_xml_entities(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(idx) = rest.find('&') {
        out.push_str(&rest[..idx]);
        rest = &rest[idx..];
        let Some(semi) = rest.find(';').filter(|semi| *semi <= 12) else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let entity = &rest[1..semi];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                u32::from_str_radix(&entity[2..], 16)
                    .ok()
                    .and_then(char::from_u32)
            }
            _ if entity.starts_with('#') => {
                entity[1..].parse::<u32>().ok().and_then(char::from_u32)
            }
            _ => None,
        };
        if let Some(ch) = decoded {
            out.push(ch);
            rest = &rest[semi + 1..];
        } else {
            out.push('&');
            rest = &rest[1..];
        }
    }
    out.push_str(rest);
    out
}

fn parse_xml_text(content: &str) -> String {
    let trimmed = content.trim();
    if let Some(inner) = trimmed
        .strip_prefix("<![CDATA[")
        .and_then(|rest| rest.strip_suffix("]]>"))
    {
        sanitize_text(inner)
    } else {
        sanitize_text(&decode_xml_entities(content))
    }
}

fn sanitize_text(text: &str) -> String {
    text.chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .take(MAX_ITEM_TEXT_CHARS)
        .collect::<String>()
        .trim()
        .to_owned()
}

fn take_varint(data: &[u8], pos: &mut usize) -> Result<u64, String> {
    let mut value = 0u64;
    let mut shift = 0u32;
    for _ in 0..10 {
        let byte = *data
            .get(*pos)
            .ok_or_else(|| "弹幕响应在 varint 中途结束".to_owned())?;
        *pos += 1;
        value |= u64::from(byte & 0x7F) << shift;
        if byte & 0x80 == 0 {
            return Ok(value);
        }
        shift += 7;
        if shift >= 64 {
            break;
        }
    }
    Err("弹幕响应 varint 过长".to_owned())
}

fn take_bytes<'a>(data: &'a [u8], pos: &mut usize) -> Result<&'a [u8], String> {
    let len = take_varint(data, pos)? as usize;
    let end = pos
        .checked_add(len)
        .filter(|end| *end <= data.len())
        .ok_or_else(|| "弹幕响应长度字段越界".to_owned())?;
    let slice = &data[*pos..end];
    *pos = end;
    Ok(slice)
}

fn skip_field(data: &[u8], pos: &mut usize, wire: u8) -> Result<(), String> {
    match wire {
        0 => {
            let _ = take_varint(data, pos)?;
        }
        1 => {
            *pos = pos
                .checked_add(8)
                .filter(|end| *end <= data.len())
                .ok_or_else(|| "弹幕响应 fixed64 越界".to_owned())?;
        }
        2 => {
            let _ = take_bytes(data, pos)?;
        }
        5 => {
            *pos = pos
                .checked_add(4)
                .filter(|end| *end <= data.len())
                .ok_or_else(|| "弹幕响应 fixed32 越界".to_owned())?;
        }
        other => return Err(format!("不支持的 protobuf wire type：{other}")),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn varint(mut value: u64, out: &mut Vec<u8>) {
        loop {
            let mut byte = (value & 0x7F) as u8;
            value >>= 7;
            if value != 0 {
                byte |= 0x80;
            }
            out.push(byte);
            if value == 0 {
                break;
            }
        }
    }

    fn field_varint(field: u32, value: u64, out: &mut Vec<u8>) {
        varint(u64::from(field) << 3, out);
        varint(value, out);
    }

    fn field_bytes(field: u32, bytes: &[u8], out: &mut Vec<u8>) {
        varint((u64::from(field) << 3) | 2, out);
        varint(bytes.len() as u64, out);
        out.extend_from_slice(bytes);
    }

    fn elem(time: u64, mode: u64, color: u64, text: &str) -> Vec<u8> {
        let mut out = Vec::new();
        field_varint(2, time, &mut out);
        field_varint(3, mode, &mut out);
        field_varint(4, 25, &mut out);
        field_varint(5, color, &mut out);
        field_bytes(7, text.as_bytes(), &mut out);
        out
    }

    #[test]
    fn parses_elem_fields_and_sorts_by_time() {
        let mut reply = Vec::new();
        field_bytes(1, &elem(3200, 1, 0xFF_FF_FF, "后面的弹幕"), &mut reply);
        field_bytes(1, &elem(500, 5, 0xFE_03_01, " 第一条 "), &mut reply);
        let items = parse_seg_reply(&reply).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].time_ms, 500);
        assert_eq!(items[0].mode, 5);
        assert_eq!(items[0].color, 0xFE0301);
        assert_eq!(items[0].text, "第一条");
        assert_eq!(items[1].text, "后面的弹幕");
    }

    #[test]
    fn skips_empty_text_and_rejects_truncated_payload() {
        let mut reply = Vec::new();
        field_bytes(1, &elem(100, 1, 0xFF_FF_FF, "   "), &mut reply);
        assert!(parse_seg_reply(&reply).unwrap().is_empty());
        assert!(parse_seg_reply(&[0x0A, 0x10, 0x08]).is_err());
    }

    #[test]
    fn parses_xml_entities_attributes_and_sorts() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<i>
  <!-- comment -->
  <d p="3.5,1,25,16777215,1,0,uid,row">第二条 &amp; &lt;tag&gt; &#x4E2D;</d>
  <d p='0.25,5,18,16711680,1,0,uid,row'>顶部文本</d>
  <d p="0.25,4,25,255,1,0,uid,row"><![CDATA[底部<CDATA>]]></d>
  <d p="bad,1,25,1">忽略</d>
  <d p="1.0,1,25,1">   </d>
</i>"#;
        let items = parse_xml(xml).unwrap();
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].time_ms, 250);
        assert_eq!(items[0].mode, 5);
        assert_eq!(items[0].size, 18);
        assert_eq!(items[0].color, 0xFF0000);
        assert_eq!(items[0].text, "顶部文本");
        assert_eq!(items[1].mode, 4);
        assert_eq!(items[1].text, "底部<CDATA>");
        assert_eq!(items[2].time_ms, 3500);
        assert_eq!(items[2].text, "第二条 & <tag> 中");
    }

    #[test]
    fn rejects_non_danmaku_xml_and_unclosed_tags() {
        assert!(parse_xml("<root><a/></root>").is_err());
        assert!(parse_xml("<i><d p=\"1,1,25,1\">缺失结尾</i>").is_err());
        assert!(parse_xml("<i></i>").unwrap().is_empty());
    }

    #[test]
    fn finds_sidecar_xml_case_insensitively() {
        let dir = std::env::temp_dir().join(format!(
            "moyin-danmaku-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let video = dir.join("Demo.mkv");
        fs::write(&video, b"").unwrap();
        fs::write(dir.join("demo.DANMAKU.XML"), b"<i></i>").unwrap();
        fs::write(dir.join("DEMO.xml"), b"<i></i>").unwrap();
        let found = find_external_danmaku(&video).unwrap();
        assert_eq!(found.file_name().unwrap(), "DEMO.xml");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn ignores_unknown_wire_fields() {
        let mut reply = Vec::new();
        let mut item = elem(1000, 1, 0xFF_FF_FF, "带未知字段");
        field_varint(99, 7, &mut item);
        field_bytes(42, b"ignored", &mut item);
        field_bytes(1, &item, &mut reply);
        let items = parse_seg_reply(&reply).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].text, "带未知字段");
    }
}
