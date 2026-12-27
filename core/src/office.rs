//! v27 Office 文档：docx / xlsx / pptx 的读取、创建与 OOXML 级编辑。
//! 不执行宏/外部代码；只处理当前工作区内的文件，使用有界的 ZIP / XML 解析。

use crate::store::Store;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;

pub const OFFICE_MAX_BYTES: usize = 20 * 1024 * 1024;
pub const OFFICE_MAX_XML: usize = 16 * 1024 * 1024;
pub const OFFICE_MAX_UNZIP: usize = 80 * 1024 * 1024;
pub const OFFICE_MAX_ENTRIES: usize = 2000;
const MAX_DOCX_BLOCKS: usize = 2000;
const MAX_TABLE_ROWS: usize = 500;
const MAX_TABLE_COLS: usize = 50;
const MAX_TEXT_CHARS: usize = 20000;
const MAX_MEDIA_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OfficeKind { Docx, Xlsx, Pptx }

impl OfficeKind {
    pub fn as_str(self) -> &'static str { match self { OfficeKind::Docx => "docx", OfficeKind::Xlsx => "xlsx", OfficeKind::Pptx => "pptx" } }
    pub fn label(self) -> &'static str { match self { OfficeKind::Docx => "Word 文档", OfficeKind::Xlsx => "Excel 工作簿", OfficeKind::Pptx => "PowerPoint 演示文稿" } }
}

pub fn kind_of(name: &str) -> Option<OfficeKind> {
    let ext = crate::upload::extension_of(name);
    match ext.as_str() { "docx" => Some(OfficeKind::Docx), "xlsx" => Some(OfficeKind::Xlsx), "pptx" => Some(OfficeKind::Pptx), _ => None }
}

pub fn is_macro_ext(name: &str) -> bool {
    matches!(crate::upload::extension_of(name).as_str(), "docm" | "xlsm" | "pptm" | "dotm" | "xltm" | "potm" | "xlam" | "ppam")
}

pub fn mime_of(kind: OfficeKind) -> &'static str {
    match kind {
        OfficeKind::Docx => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        OfficeKind::Xlsx => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        OfficeKind::Pptx => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
    }
}

// ---------------- bounded ZIP (stored + deflate read; stored write) ----------------

fn le16(d: &[u8], o: usize) -> Result<u16, String> {
    if o + 2 > d.len() { return Err("ZIP 数据截断".into()); }
    Ok(u16::from_le_bytes([d[o], d[o + 1]]))
}
fn le32(d: &[u8], o: usize) -> Result<u32, String> {
    if o + 4 > d.len() { return Err("ZIP 数据截断".into()); }
    Ok(u32::from_le_bytes([d[o], d[o + 1], d[o + 2], d[o + 3]]))
}
fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &b in bytes {
        crc ^= b as u32;
        for _ in 0..8 { if crc & 1 != 0 { crc = (crc >> 1) ^ 0xedb8_8320; } else { crc >>= 1; } }
    }
    !crc
}
struct BitReader<'a> { data: &'a [u8], pos: usize, bit: u32, nbits: u8 }
impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self { Self { data, pos: 0, bit: 0, nbits: 0 } }
    fn bits(&mut self, n: u8) -> Result<u32, String> {
        if n == 0 { return Ok(0); }
        while self.nbits < n {
            if self.pos >= self.data.len() { return Err("deflate 数据截断".into()); }
            self.bit |= (self.data[self.pos] as u32) << self.nbits;
            self.pos += 1; self.nbits += 8;
        }
        let mask = if n >= 32 { u32::MAX } else { (1u32 << n) - 1 };
        let v = self.bit & mask; self.bit >>= n; self.nbits -= n; Ok(v)
    }
    fn align_byte(&mut self) { let drop = self.nbits % 8; self.bit >>= drop; self.nbits -= drop; }
    fn take_u16_aligned(&mut self) -> Result<u16, String> {
        self.align_byte();
        if self.pos + 2 > self.data.len() { return Err("deflate stored 块截断".into()); }
        let v = u16::from_le_bytes([self.data[self.pos], self.data[self.pos + 1]]); self.pos += 2; Ok(v)
    }
}
struct Huffman { counts: Vec<u16>, symbols: Vec<u16>, max_bits: u8 }
impl Huffman {
    fn build(lengths: &[u8]) -> Result<Self, String> {
        let max_bits = lengths.iter().copied().max().unwrap_or(0);
        if max_bits > 15 { return Err("Huffman 码长超过 15".into()); }
        let mut counts = vec![0u16; 16];
        for &l in lengths { if l > 0 { counts[l as usize] = counts[l as usize].saturating_add(1); } }
        if max_bits == 0 { return Ok(Self { counts, symbols: Vec::new(), max_bits: 0 }); }
        let mut left: i32 = 1;
        for bits in 1..=15usize { left <<= 1; left -= counts[bits] as i32; if left < 0 { return Err("deflate Huffman 码表超订".into()); } }
        let mut offs = [0usize; 16]; let mut sum = 0usize;
        for bits in 1..=15 { offs[bits] = sum; sum += counts[bits] as usize; }
        let mut symbols = vec![0u16; sum];
        for (sym, &l) in lengths.iter().enumerate() {
            if l > 0 { let idx = offs[l as usize]; if idx >= symbols.len() { return Err("deflate 符号表错误".into()); } symbols[idx] = sym as u16; offs[l as usize] += 1; }
        }
        Ok(Self { counts, symbols, max_bits })
    }
    fn decode(&self, br: &mut BitReader) -> Result<u16, String> {
        if self.max_bits == 0 { return Err("deflate 空 Huffman 表".into()); }
        let mut code: i32 = 0; let mut first: i32 = 0; let mut index: usize = 0;
        for len in 1..=self.max_bits as usize {
            code |= br.bits(1)? as i32;
            let count = self.counts[len] as i32;
            if code - count < first {
                let pos = index + (code - first) as usize;
                if pos >= self.symbols.len() { return Err("deflate 符号越界".into()); }
                return Ok(self.symbols[pos]);
            }
            index += count as usize; first += count; first <<= 1; code <<= 1;
        }
        Err("deflate Huffman 码无效".into())
    }
}
const LEN_BASE: [usize; 29] = [3,4,5,6,7,8,9,10,11,13,15,17,19,23,27,31,35,43,51,59,67,83,99,115,131,163,195,227,258];
const LEN_EXTRA: [u8; 29] = [0,0,0,0,0,0,0,0,1,1,1,1,2,2,2,2,3,3,3,3,4,4,4,4,5,5,5,5,0];
const DIST_BASE: [usize; 30] = [1,2,3,4,5,7,9,13,17,25,33,49,65,97,129,193,257,385,513,769,1025,1537,2049,3073,4097,6145,8193,12289,16385,24577];
const DIST_EXTRA: [u8; 30] = [0,0,0,0,1,1,2,2,3,3,4,4,5,5,6,6,7,7,8,8,9,9,10,10,11,11,12,12,13,13];
fn inflate_block(br: &mut BitReader, lit: &Huffman, dist: &Huffman, out: &mut Vec<u8>, max_out: usize) -> Result<(), String> {
    loop {
        let sym = lit.decode(br)?;
        if sym < 256 {
            if out.len() >= max_out { return Err("deflate 输出超过上限".into()); }
            out.push(sym as u8);
        } else if sym == 256 { return Ok(()); }
        else {
            let li = sym as usize - 257;
            if li >= LEN_BASE.len() { return Err("deflate 长度码无效".into()); }
            let len = LEN_BASE[li] + br.bits(LEN_EXTRA[li])? as usize;
            let dsym = dist.decode(br)? as usize;
            if dsym >= DIST_BASE.len() { return Err("deflate 距离码无效".into()); }
            let d = DIST_BASE[dsym] + br.bits(DIST_EXTRA[dsym])? as usize;
            if d == 0 || d > out.len() { return Err("deflate 回溯距离越界".into()); }
            if out.len() + len > max_out { return Err("deflate 输出超过上限".into()); }
            for _ in 0..len { let b = out[out.len() - d]; out.push(b); }
        }
    }
}
fn inflate_raw(data: &[u8], max_out: usize) -> Result<Vec<u8>, String> {
    let mut br = BitReader::new(data); let mut out = Vec::new(); let mut blocks = 0usize;
    loop {
        blocks += 1; if blocks > 1000 { return Err("deflate 块过多".into()); }
        let bfinal = br.bits(1)?; let btype = br.bits(2)?;
        match btype {
            0 => {
                let len = br.take_u16_aligned()?; let nlen = br.take_u16_aligned()?;
                if len != !nlen { return Err("deflate stored 块长度校验失败".into()); }
                let need = len as usize;
                if out.len() + need > max_out { return Err("deflate 输出超过上限".into()); }
                if br.pos + need > br.data.len() { return Err("deflate stored 块截断".into()); }
                out.extend_from_slice(&br.data[br.pos..br.pos + need]); br.pos += need;
            }
            1 => {
                let mut lens = [0u8; 288];
                for (i, slot) in lens.iter_mut().enumerate() { *slot = if i <= 143 { 8 } else if i <= 255 { 9 } else if i <= 279 { 7 } else { 8 }; }
                let lit = Huffman::build(&lens)?; let dist = Huffman::build(&[5u8; 32])?;
                inflate_block(&mut br, &lit, &dist, &mut out, max_out)?;
            }
            2 => {
                let hlit = br.bits(5)? as usize + 257; let hdist = br.bits(5)? as usize + 1; let hclen = br.bits(4)? as usize + 4;
                if hlit > 286 || hdist > 32 { return Err("deflate 动态码表长度无效".into()); }
                const ORDER: [usize; 19] = [16,17,18,0,8,7,9,6,10,5,11,4,12,3,13,2,14,1,15];
                let mut cl = [0u8; 19]; for i in 0..hclen { cl[ORDER[i]] = br.bits(3)? as u8; }
                let clh = Huffman::build(&cl)?;
                let mut lens: Vec<u8> = Vec::with_capacity(hlit + hdist);
                while lens.len() < hlit + hdist {
                    let sym = clh.decode(&mut br)?;
                    match sym {
                        0..=15 => lens.push(sym as u8),
                        16 => { let prev = *lens.last().ok_or_else(|| "deflate 重复码缺少前值".to_string())?; let rep = 3 + br.bits(2)? as usize; if lens.len() + rep > hlit + hdist { return Err("deflate 码长重复越界".into()); } for _ in 0..rep { lens.push(prev); } }
                        17 => { let rep = 3 + br.bits(3)? as usize; if lens.len() + rep > hlit + hdist { return Err("deflate 零重复越界".into()); } for _ in 0..rep { lens.push(0); } }
                        18 => { let rep = 11 + br.bits(7)? as usize; if lens.len() + rep > hlit + hdist { return Err("deflate 长零重复越界".into()); } for _ in 0..rep { lens.push(0); } }
                        _ => return Err("deflate 码长符号无效".into()),
                    }
                }
                let lit = Huffman::build(&lens[..hlit])?; let dist = Huffman::build(&lens[hlit..])?;
                inflate_block(&mut br, &lit, &dist, &mut out, max_out)?;
            }
            _ => return Err("deflate 块类型无效".into()),
        }
        if bfinal == 1 { break; }
    }
    Ok(out)
}
fn zip_path_ok(name: &str) -> bool {
    if name.is_empty() || name.len() > 240 || name.starts_with('/') || name.starts_with('\\') || name.contains('\\') || name.contains(':') || name.chars().any(|c| c.is_control()) { return false; }
    for seg in name.split('/') { if seg.is_empty() || seg == "." || seg == ".." { return false; } }
    true
}
fn read_zip(data: &[u8], max_total: usize, max_files: usize) -> Result<Vec<(String, Vec<u8>)>, String> {
    if data.len() < 22 || data.len() > OFFICE_MAX_BYTES + 1024 { return Err("不是有效 ZIP（文件太小或超过上限）".into()); }
    if data[..4] != [0x50, 0x4b, 0x03, 0x04] { return Err("不是有效 ZIP/OOXML（缺少 PK 头；加密文档或旧 .doc/.xls/.ppt 二进制格式不支持）".into()); }
    let start = data.len().saturating_sub(65557);
    let mut eocd = None;
    for i in (start..=data.len() - 22).rev() { if data[i..i + 4] == [0x50, 0x4b, 0x05, 0x06] { eocd = Some(i); break; } }
    let eocd = eocd.ok_or_else(|| "不是有效 ZIP：找不到中央目录尾".to_string())?;
    let disk = le16(data, eocd + 4)?; let cd_disk = le16(data, eocd + 6)?;
    let count_disk = le16(data, eocd + 8)?; let count_total = le16(data, eocd + 10)?;
    if disk != 0 || cd_disk != 0 || count_disk != count_total { return Err("不支持分卷 ZIP".into()); }
    if count_total == 0 { return Err("ZIP 为空".into()); }
    if count_total as usize > max_files + 16 { return Err(format!("ZIP 条目过多（最多 {} 个）", max_files)); }
    let cd_size = le32(data, eocd + 12)? as usize; let cd_off = le32(data, eocd + 16)? as usize;
    if cd_off.checked_add(cd_size).map(|x| x > data.len()).unwrap_or(true) { return Err("ZIP 中央目录越界".into()); }
    let mut pos = cd_off; let mut out = Vec::new(); let mut total = 0usize; let mut seen: HashSet<String> = HashSet::new();
    for _ in 0..count_total {
        if pos + 46 > data.len() || data[pos..pos + 4] != [0x50, 0x4b, 0x01, 0x02] { return Err("ZIP 中央目录损坏".into()); }
        let flags = le16(data, pos + 8)?; let method = le16(data, pos + 10)?;
        let crc_expect = le32(data, pos + 16)?; let comp_size = le32(data, pos + 20)? as usize; let uncomp_size = le32(data, pos + 24)? as usize;
        let name_len = le16(data, pos + 28)? as usize; let extra_len = le16(data, pos + 30)? as usize; let comment_len = le16(data, pos + 32)? as usize;
        let local_off = le32(data, pos + 42)? as usize;
        if pos + 46 + name_len + extra_len + comment_len > data.len() { return Err("ZIP 目录项截断".into()); }
        let name = std::str::from_utf8(&data[pos + 46..pos + 46 + name_len]).map_err(|_| "ZIP 文件名不是 UTF-8".to_string())?.to_string();
        pos += 46 + name_len + extra_len + comment_len;
        if flags & 1 != 0 { return Err("不支持加密 ZIP/OOXML 文档".into()); }
        if name.ends_with('/') || name.ends_with('\\') { continue; }
        if !zip_path_ok(&name) { return Err(format!("ZIP 含不安全路径：{}", name)); }
        if !seen.insert(name.clone()) { return Err(format!("ZIP 含重复路径：{}", name)); }
        if out.len() >= max_files { return Err(format!("ZIP 文件数超过上限（最多 {} 个）", max_files)); }
        if comp_size == 0xffff_ffffusize || uncomp_size == 0xffff_ffffusize || local_off == 0xffff_ffffusize { return Err("不支持 ZIP64".into()); }
        if comp_size > max_total || uncomp_size > max_total { return Err("ZIP 条目声明大小超过上限".into()); }
        if local_off + 30 > data.len() || data[local_off..local_off + 4] != [0x50, 0x4b, 0x03, 0x04] { return Err("ZIP 本地头损坏".into()); }
        let lflags = le16(data, local_off + 6)?; if lflags & 1 != 0 { return Err("不支持加密 ZIP/OOXML 文档".into()); }
        let lname_len = le16(data, local_off + 26)? as usize; let lextra_len = le16(data, local_off + 28)? as usize;
        let lname = std::str::from_utf8(data.get(local_off + 30..local_off + 30 + lname_len).ok_or("ZIP 本地头截断")?).map_err(|_| "ZIP 本地文件名不是 UTF-8".to_string())?;
        if lname != name { return Err("ZIP 本地头与目录文件名不一致".into()); }
        let ds = local_off + 30 + lname_len + lextra_len;
        let de = ds.checked_add(comp_size).ok_or("ZIP 偏移溢出")?;
        if de > data.len() { return Err("ZIP 压缩数据截断".into()); }
        let comp = &data[ds..de];
        let bytes = match method {
            0 => { if comp_size != uncomp_size { return Err("ZIP 存储条目大小不一致".into()); } comp.to_vec() }
            8 => inflate_raw(comp, max_total.min(uncomp_size.saturating_add(1)))?,
            _ => return Err(format!("不支持的 ZIP 压缩方法：{}（只支持 stored/deflate）", method)),
        };
        if method == 8 && bytes.len() != uncomp_size { return Err("ZIP 解压后大小与声明不符".into()); }
        if bytes.len() > max_total { return Err("ZIP 解压内容超过上限".into()); }
        if crc32(&bytes) != crc_expect { return Err(format!("ZIP 条目 CRC 校验失败：{}", name)); }
        total = total.checked_add(bytes.len()).ok_or("ZIP 总大小溢出")?; if total > max_total { return Err("ZIP 解压总大小超过上限".into()); }
        out.push((name, bytes));
    }
    Ok(out)
}
fn write_zip(entries: &[(String, Vec<u8>)]) -> Result<Vec<u8>, String> {
    let mut out: Vec<u8> = Vec::new(); let mut central: Vec<u8> = Vec::new();
    let mut count = 0u16;
    for (name, data) in entries {
        if !zip_path_ok(name) { return Err(format!("写出 ZIP 路径不安全：{}", name)); }
        if count == u16::MAX { return Err("ZIP 条目过多".into()); }
        let off = out.len() as u32; let crc = crc32(data); let nb = name.as_bytes();
        let nlen = u16::try_from(nb.len()).map_err(|_| "ZIP 文件名过长")?;
        let sz = u32::try_from(data.len()).map_err(|_| "ZIP 条目过大")?;
        out.extend_from_slice(&0x04034b50u32.to_le_bytes()); out.extend_from_slice(&20u16.to_le_bytes()); out.extend_from_slice(&0x0800u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); out.extend_from_slice(&0u16.to_le_bytes()); out.extend_from_slice(&0x0021u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes()); out.extend_from_slice(&sz.to_le_bytes()); out.extend_from_slice(&sz.to_le_bytes());
        out.extend_from_slice(&nlen.to_le_bytes()); out.extend_from_slice(&0u16.to_le_bytes()); out.extend_from_slice(nb); out.extend_from_slice(data);
        central.extend_from_slice(&0x02014b50u32.to_le_bytes()); central.extend_from_slice(&20u16.to_le_bytes()); central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0x0800u16.to_le_bytes()); central.extend_from_slice(&0u16.to_le_bytes()); central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0x0021u16.to_le_bytes()); central.extend_from_slice(&crc.to_le_bytes()); central.extend_from_slice(&sz.to_le_bytes()); central.extend_from_slice(&sz.to_le_bytes());
        central.extend_from_slice(&nlen.to_le_bytes()); central.extend_from_slice(&0u16.to_le_bytes()); central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes()); central.extend_from_slice(&0u16.to_le_bytes()); central.extend_from_slice(&0u32.to_le_bytes()); central.extend_from_slice(&off.to_le_bytes()); central.extend_from_slice(nb);
        count += 1;
    }
    let cd_off = out.len() as u32; let cd_size = central.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x06054b50u32.to_le_bytes()); out.extend_from_slice(&0u16.to_le_bytes()); out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes()); out.extend_from_slice(&count.to_le_bytes()); out.extend_from_slice(&cd_size.to_le_bytes()); out.extend_from_slice(&cd_off.to_le_bytes()); out.extend_from_slice(&0u16.to_le_bytes());
    Ok(out)
}

// ---------------- compact XML DOM (namespace-prefix agnostic by local-name helpers) ----------------

#[derive(Clone, Debug)]
enum XChild { Node(XNode), Text(String) }
#[derive(Clone, Debug)]
struct XNode { name: String, attrs: Vec<(String, String)>, children: Vec<XChild> }

fn local(n: &str) -> &str { n.rsplit(':').next().unwrap_or(n) }
fn attrs_get<'a>(n: &'a XNode, local_name: &str) -> Option<&'a str> { n.attrs.iter().find(|(k, _)| local(k) == local_name).map(|(_, v)| v.as_str()) }
fn attr_exact<'a>(n: &'a XNode, key: &str) -> Option<&'a str> { n.attrs.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str()) }
fn xml_escape_text(s: &str) -> String { let mut o = String::with_capacity(s.len()); for c in s.chars() { match c { '&' => o.push_str("&amp;"), '<' => o.push_str("&lt;"), '>' => o.push_str("&gt;"), _ => o.push(c) } } o }
fn xml_escape_attr(s: &str) -> String { let mut o = String::with_capacity(s.len()); for c in s.chars() { match c { '&' => o.push_str("&amp;"), '<' => o.push_str("&lt;"), '>' => o.push_str("&gt;"), '"' => o.push_str("&quot;"), '\'' => o.push_str("&apos;"), '\n' => o.push_str("&#10;"), '\r' => o.push_str("&#13;"), '\t' => o.push_str("&#9;"), _ => o.push(c) } } o }
fn xml_unescape(s: &str) -> Result<String, String> {
    if !s.contains('&') { return Ok(s.to_string()); }
    let mut o = String::with_capacity(s.len()); let mut it = s.char_indices().peekable();
    while let Some((i, c)) = it.next() {
        if c != '&' { o.push(c); continue; }
        let rest = &s[i + 1..]; let Some(end) = rest.find(';') else { return Err("XML 实体缺少分号".into()); };
        if end > 12 { return Err("XML 实体过长".into()); }
        let ent = &rest[..end]; let val = match ent {
            "amp" => '&', "lt" => '<', "gt" => '>', "quot" => '"', "apos" => '\'',
            _ if ent.starts_with("#x") || ent.starts_with("#X") => char::from_u32(u32::from_str_radix(&ent[2..], 16).map_err(|_| "XML 数字实体无效")?).ok_or("XML 数字实体无效")?,
            _ if ent.starts_with('#') => char::from_u32(ent[1..].parse::<u32>().map_err(|_| "XML 数字实体无效")?).ok_or("XML 数字实体无效")?,
            _ => return Err(format!("不支持的 XML 实体：&{};", ent)),
        };
        o.push(val); for _ in 0..(end + 1) { it.next(); }
    }
    Ok(o)
}
fn serialize_node(n: &XNode, out: &mut String) {
    out.push('<'); out.push_str(&n.name);
    for (k, v) in &n.attrs { out.push(' '); out.push_str(k); out.push_str("=\""); out.push_str(&xml_escape_attr(v)); out.push('"'); }
    out.push('>');
    for ch in &n.children { match ch { XChild::Node(c) => serialize_node(c, out), XChild::Text(t) => out.push_str(&xml_escape_text(t)) } }
    out.push_str("</"); out.push_str(&n.name); out.push('>');
}
fn serialize_xml(n: &XNode) -> String { let mut o = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n"); serialize_node(n, &mut o); o }
struct XParser<'a> { s: &'a [u8], pos: usize, nodes: usize, max_nodes: usize, max_depth: usize }
impl<'a> XParser<'a> {
    fn new(s: &'a [u8], max_nodes: usize) -> Self { Self { s, pos: if s.starts_with(&[0xEF, 0xBB, 0xBF]) { 3 } else { 0 }, nodes: 0, max_nodes, max_depth: 48 } }
    fn starts(&self, pat: &[u8]) -> bool { self.s.get(self.pos..self.pos + pat.len()).map(|x| x == pat).unwrap_or(false) }
    fn skip_ws(&mut self) { while self.pos < self.s.len() && matches!(self.s[self.pos], b' ' | b'\t' | b'\r' | b'\n') { self.pos += 1; } }
    fn find(&self, pat: &[u8]) -> Option<usize> { if self.pos > self.s.len() { return None; } self.s[self.pos..].windows(pat.len()).position(|w| w == pat).map(|x| x + self.pos) }
    fn name(&mut self) -> Result<String, String> {
        let start = self.pos;
        while self.pos < self.s.len() && !matches!(self.s[self.pos], b' ' | b'\t' | b'\r' | b'\n' | b'/' | b'>' | b'=') { self.pos += 1; }
        if self.pos == start { return Err("XML 标签/属性名为空".into()); }
        std::str::from_utf8(&self.s[start..self.pos]).map(|x| x.to_string()).map_err(|_| "XML 名称不是 UTF-8".into())
    }
    fn skip_misc(&mut self) -> Result<(), String> {
        loop {
            self.skip_ws();
            if self.starts(b"<!--") { let Some(e) = self.find(b"-->") else { return Err("XML 注释未闭合".into()); }; self.pos = e + 3; }
            else if self.starts(b"<?") { let Some(e) = self.find(b"?>") else { return Err("XML 处理指令未闭合".into()); }; self.pos = e + 2; }
            else if self.starts(b"<!DOCTYPE") || self.starts(b"<!ENTITY") { return Err("XML 含 DTD/实体声明，拒绝解析".into()); }
            else { break; }
        }
        Ok(())
    }
    fn parse_doc(&mut self) -> Result<XNode, String> {
        self.skip_misc()?;
        if self.pos >= self.s.len() || self.s[self.pos] != b'<' { return Err("XML 缺少根元素".into()); }
        let n = self.parse_node(0)?; self.skip_misc()?;
        if self.pos != self.s.len() { return Err(format!("XML 根元素后有多余内容（偏移 {}）", self.pos)); }
        Ok(n)
    }
    fn parse_node(&mut self, depth: usize) -> Result<XNode, String> {
        if depth > self.max_depth { return Err("XML 嵌套过深".into()); }
        if !self.starts(b"<") { return Err("XML 节点缺少 <".into()); }
        self.pos += 1;
        let name = self.name()?;
        self.nodes += 1; if self.nodes > self.max_nodes { return Err("XML 节点数超过上限".into()); }
        let mut attrs = Vec::new();
        loop {
            self.skip_ws();
            if self.pos >= self.s.len() { return Err("XML 标签未闭合".into()); }
            if self.starts(b"/>") { self.pos += 2; return Ok(XNode { name, attrs, children: Vec::new() }); }
            if self.s[self.pos] == b'>' { self.pos += 1; break; }
            let k = self.name()?; self.skip_ws();
            if self.pos >= self.s.len() || self.s[self.pos] != b'=' { return Err(format!("XML 属性 {} 缺少 =", k)); }
            self.pos += 1; self.skip_ws();
            if self.pos >= self.s.len() || !matches!(self.s[self.pos], b'"' | b'\'') { return Err(format!("XML 属性 {} 值未加引号", k)); }
            let q = self.s[self.pos]; self.pos += 1; let start = self.pos;
            while self.pos < self.s.len() && self.s[self.pos] != q { self.pos += 1; }
            if self.pos >= self.s.len() { return Err(format!("XML 属性 {} 值未闭合", k)); }
            let raw = std::str::from_utf8(&self.s[start..self.pos]).map_err(|_| "XML 属性不是 UTF-8".to_string())?;
            let v = xml_unescape(raw)?; self.pos += 1; attrs.push((k, v));
        }
        let mut children = Vec::new();
        loop {
            if self.pos >= self.s.len() { return Err(format!("XML 元素 <{}> 未闭合", name)); }
            if self.starts(b"<!--") { let Some(e) = self.find(b"-->") else { return Err("XML 注释未闭合".into()); }; self.pos = e + 3; continue; }
            if self.starts(b"<![CDATA[") { let Some(e) = self.find(b"]]>") else { return Err("XML CDATA 未闭合".into()); }; let raw = std::str::from_utf8(&self.s[self.pos + 9..e]).map_err(|_| "XML CDATA 不是 UTF-8".to_string())?; children.push(XChild::Text(raw.to_string())); self.pos = e + 3; continue; }
            if self.starts(b"<?") { let Some(e) = self.find(b"?>") else { return Err("XML 处理指令未闭合".into()); }; self.pos = e + 2; continue; }
            if self.starts(b"</") {
                self.pos += 2; let close = self.name()?; self.skip_ws();
                if self.pos >= self.s.len() || self.s[self.pos] != b'>' { return Err("XML 结束标签未闭合".into()); }
                self.pos += 1;
                if close != name { return Err(format!("XML 标签不匹配：<{}> 与 </{}>", name, close)); }
                break;
            }
            if self.pos < self.s.len() && self.s[self.pos] == b'<' { children.push(XChild::Node(self.parse_node(depth + 1)?)); continue; }
            let start = self.pos; while self.pos < self.s.len() && self.s[self.pos] != b'<' { self.pos += 1; }
            let raw = std::str::from_utf8(&self.s[start..self.pos]).map_err(|_| "XML 文本不是 UTF-8".to_string())?;
            let t = xml_unescape(raw)?; if !t.is_empty() { children.push(XChild::Text(t)); }
        }
        Ok(XNode { name, attrs, children })
    }
}
fn parse_xml(data: &[u8], max_nodes: usize) -> Result<XNode, String> {
    if data.len() > OFFICE_MAX_XML { return Err("XML 部分过大（超过上限）".into()); }
    let mut p = XParser::new(data, max_nodes); p.parse_doc()
}
fn ensure_ns(n: &mut XNode, prefix: &str, uri: &str) {
    let key = format!("xmlns:{}", prefix);
    if !n.attrs.iter().any(|(k, _)| k == &key) { n.attrs.push((key, uri.to_string())); }
}
fn child_nodes<'a>(n: &'a XNode, want: &str) -> Vec<&'a XNode> { n.children.iter().filter_map(|c| if let XChild::Node(x) = c { if local(&x.name) == want { Some(x) } else { None } } else { None }).collect() }
fn descendant_text(n: &XNode) -> String {
    let mut o = String::new(); for c in &n.children { match c { XChild::Text(t) => o.push_str(t), XChild::Node(x) => o.push_str(&descendant_text(x)) } } o
}
fn node_by_path_mut<'a>(root: &'a mut XNode, path: &[usize]) -> Option<&'a mut XNode> {
    let mut cur = root;
    for &idx in path {
        let Some(XChild::Node(x)) = cur.children.get_mut(idx) else { return None; };
        cur = x;
    }
    Some(cur)
}

// OOXML common namespace URIs
const NS_W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const NS_R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const NS_WP: &str = "http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing";
const NS_A: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
const NS_PIC: &str = "http://schemas.openxmlformats.org/drawingml/2006/picture";

fn parse_fragment_docx(xml: &str) -> Result<Vec<XChild>, String> {
    let wrapped = format!("<__qz xmlns:w=\"{}\" xmlns:r=\"{}\" xmlns:wp=\"{}\" xmlns:a=\"{}\" xmlns:pic=\"{}\">{}</__qz>", NS_W, NS_R, NS_WP, NS_A, NS_PIC, xml);
    let root = parse_xml(wrapped.as_bytes(), 200_000)?;
    Ok(root.children)
}
fn zip_get<'a>(parts: &'a [(String, Vec<u8>)], name: &str) -> Option<&'a [u8]> { parts.iter().find(|(n, _)| n == name).map(|(_, b)| b.as_slice()) }
fn zip_set(parts: &mut Vec<(String, Vec<u8>)>, name: &str, bytes: Vec<u8>) {
    if let Some((_, old)) = parts.iter_mut().find(|(n, _)| n == name) { *old = bytes; } else { parts.push((name.to_string(), bytes)); }
}
fn parse_part(parts: &[(String, Vec<u8>)], name: &str, max_nodes: usize) -> Result<XNode, String> {
    let b = zip_get(parts, name).ok_or_else(|| format!("OOXML 缺少部件：{}", name))?;
    parse_xml(b, max_nodes).map_err(|e| format!("{} 解析失败：{}", name, e))
}

// ---------------- shared JSON / image / write helpers ----------------

fn req_str<'a>(v: &'a Value, key: &str) -> Result<&'a str, String> {
    v.get(key).and_then(|x| x.as_str()).ok_or_else(|| format!("缺少字符串参数 {}", key))
}
fn opt_str<'a>(v: &'a Value, key: &str) -> Option<&'a str> { v.get(key).and_then(|x| x.as_str()) }
fn opt_bool(v: &Value, key: &str, default: bool) -> bool { v.get(key).and_then(|x| x.as_bool()).unwrap_or(default) }
fn bounded_text(raw: &str, what: &str, max: usize) -> Result<String, String> {
    if raw.chars().any(|c| c == '\u{0}') { return Err(format!("{}含非法 NUL 字符", what)); }
    if raw.chars().count() > max { return Err(format!("{}过长（最多 {} 字）", what, max)); }
    Ok(raw.to_string())
}
fn opt_bounded(v: &Value, key: &str, what: &str, max: usize) -> Result<Option<String>, String> {
    match v.get(key) { None | Some(Value::Null) => Ok(None), Some(Value::String(s)) => Ok(Some(bounded_text(s, what, max)?)), _ => Err(format!("{} 必须是字符串", key)) }
}
fn opt_uint(v: &Value, key: &str) -> Result<Option<u64>, String> {
    match v.get(key) { None | Some(Value::Null) => Ok(None), Some(x) => x.as_u64().map(Some).ok_or_else(|| format!("{} 必须是非负整数", key)) }
}
fn validate_color(v: &Value, key: &str) -> Result<Option<String>, String> {
    let Some(s) = opt_str(v, key) else { return Ok(None); };
    let hex = s.trim().trim_start_matches('#');
    if hex.len() != 6 || !hex.chars().all(|c| c.is_ascii_hexdigit()) { return Err(format!("{} 必须是 6 位十六进制颜色（例如 FF0000）", key)); }
    Ok(Some(hex.to_uppercase()))
}
fn norm_align(v: &Value) -> Result<Option<String>, String> {
    let Some(a) = opt_str(v, "align") else { return Ok(None); };
    let m = match a.trim().to_lowercase().as_str() { "left" | "start" => "left", "center" | "centre" => "center", "right" | "end" => "right", "justify" | "both" => "both", _ => return Err("align 只能是 left/center/right/justify".into()) };
    Ok(Some(m.to_string()))
}
fn opt_font_size(v: &Value, key: &str) -> Result<Option<u32>, String> {
    let Some(n) = opt_uint(v, key)? else { return Ok(None); };
    if !(4..=144).contains(&n) { return Err(format!("{} 必须在 4–144 pt 之间", key)); }
    Ok(Some(n as u32))
}

struct OfficeImage { bytes: Vec<u8>, ext: &'static str, mime: &'static str, w: u32, h: u32 }
fn sniff_image_dims(bytes: &[u8], ext: &str) -> Result<(u32, u32), String> {
    if ext == "png" {
        if bytes.len() < 24 || &bytes[..8] != b"\x89PNG\r\n\x1a\n" || &bytes[12..16] != b"IHDR" { return Err("不是有效 PNG 图片".into()); }
        let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]); let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        if w == 0 || h == 0 || w > 20000 || h > 20000 { return Err("PNG 尺寸无效".into()); }
        return Ok((w, h));
    }
    if bytes.len() < 4 || bytes[0] != 0xff || bytes[1] != 0xd8 { return Err("不是有效 JPEG 图片".into()); }
    let mut i = 2usize;
    while i + 3 < bytes.len() {
        if bytes[i] != 0xff { i += 1; continue; }
        let mut m = bytes[i + 1]; while m == 0xff && i + 2 < bytes.len() { i += 1; m = bytes[i + 1]; }
        i += 2;
        if m == 0xd8 || m == 0x01 || (0xd0..=0xd7).contains(&m) { continue; }
        if m == 0xd9 || m == 0xda { break; }
        if i + 2 > bytes.len() { break; }
        let seg = u16::from_be_bytes([bytes[i], bytes[i + 1]]) as usize; if seg < 2 || i + seg > bytes.len() { break; }
        if matches!(m, 0xc0 | 0xc1 | 0xc2 | 0xc3 | 0xc5 | 0xc6 | 0xc7 | 0xc9 | 0xca | 0xcb | 0xcd | 0xce | 0xcf) && seg >= 7 {
            let h = u16::from_be_bytes([bytes[i + 3], bytes[i + 4]]) as u32; let w = u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]) as u32;
            if w > 0 && h > 0 { return Ok((w, h)); }
        }
        i += seg;
    }
    Err("无法读取 JPEG 尺寸".into())
}
fn load_office_image(store: &Store, workspace_id: &str, rel: &str) -> Result<OfficeImage, String> {
    let clean = bounded_text(rel, "图片路径", 260)?;
    let path = store.resolve_ws_in(workspace_id, &clean).map_err(|e| format!("图片路径无效：{}", e))?;
    if !path.is_file() { return Err(format!("图片不存在：{}", clean)); }
    let meta = fs::metadata(&path).map_err(|e| format!("读取图片失败：{}", e))?;
    if meta.len() as usize > MAX_MEDIA_BYTES { return Err("文档内嵌图片不能超过 8MB".into()); }
    let bytes = fs::read(&path).map_err(|e| format!("读取图片失败：{}", e))?;
    let ext = crate::upload::extension_of(&clean);
    let (ext, mime) = match ext.as_str() { "png" => ("png", "image/png"), "jpg" | "jpeg" => ("jpeg", "image/jpeg"), _ => return Err("Office 内嵌图片只支持 png/jpg（请先转换格式）".into()) };
    let (w, h) = sniff_image_dims(&bytes, if ext == "png" { "png" } else { "jpg" })?;
    Ok(OfficeImage { bytes, ext, mime, w, h })
}
fn image_extents_px(img: &OfficeImage, width: Option<u64>, height: Option<u64>) -> Result<(u64, u64), String> {
    let mut w = width.unwrap_or(480); let mut h;
    if w == 0 || w > 1600 { return Err("image width 必须在 1–1600 像素之间".into()); }
    match height {
        Some(hh) => { h = hh; if h == 0 || h > 1600 { return Err("image height 必须在 1–1600 像素之间".into()); } }
        None => { h = ((w as f64) * (img.h as f64) / (img.w as f64)).round() as u64; if h == 0 { h = 1; } if h > 1600 { let s = 1600.0 / h as f64; h = 1600; w = (((w as f64) * s).round() as u64).max(1); } }
    }
    Ok((w, h))
}
fn xml_text(s: &str) -> String { xml_escape_text(s) }

// ================= DOCX =================

struct DocxMedia { next_rid: usize, next_media: usize, next_drawing: usize, rels: Vec<String>, media: Vec<(String, Vec<u8>)>, exts: HashSet<String> }
impl DocxMedia {
    fn new(next_rid: usize, next_media: usize) -> Self { Self { next_rid, next_media, next_drawing: 1, rels: Vec::new(), media: Vec::new(), exts: HashSet::new() } }
    fn add_image(&mut self, store: &Store, ws: &str, rel: &str, width: Option<u64>, height: Option<u64>) -> Result<String, String> {
        let img = load_office_image(store, ws, rel)?;
        let (wp, hp) = image_extents_px(&img, width, height)?;
        let rid = format!("rId{}", self.next_rid.max(1)); self.next_rid = self.next_rid.max(1) + 1;
        let media_name = format!("image{}.{}", self.next_media.max(1), if img.ext == "png" { "png" } else { "jpeg" }); self.next_media = self.next_media.max(1) + 1;
        let did = self.next_drawing.max(1); self.next_drawing = did + 1;
        let cx = wp * 9525; let cy = hp * 9525;
        self.rels.push(format!("<Relationship Id=\"{}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/image\" Target=\"media/{}\"/>", rid, media_name));
        self.media.push((format!("word/media/{}", media_name), img.bytes));
        self.exts.insert(img.ext.to_string());
        Ok(format!("<w:r><w:drawing><wp:inline distT=\"0\" distB=\"0\" distL=\"0\" distR=\"0\"><wp:extent cx=\"{}\" cy=\"{}\"/><wp:effectExtent l=\"0\" t=\"0\" r=\"0\" b=\"0\"/><wp:docPr id=\"{}\" name=\"Picture {}\"/><wp:cNvGraphicFramePr><a:graphicFrameLocks xmlns:a=\"{}\" noChangeAspect=\"1\"/></wp:cNvGraphicFramePr><a:graphic xmlns:a=\"{}\"><a:graphicData uri=\"http://schemas.openxmlformats.org/drawingml/2006/picture\"><pic:pic xmlns:pic=\"{}\"><pic:nvPicPr><pic:cNvPr id=\"{}\" name=\"image{}\"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed=\"{}\"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr><a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"{}\" cy=\"{}\"/></a:xfrm><a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom></pic:spPr></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r>", cx, cy, did, did, NS_A, NS_A, NS_PIC, did, did, rid, cx, cy))
    }
}

fn docx_run_props(v: &Value) -> Result<String, String> {
    let mut s = String::new();
    if opt_bool(v, "bold", false) { s.push_str("<w:b/><w:bCs/>"); }
    if opt_bool(v, "italic", false) { s.push_str("<w:i/><w:iCs/>"); }
    if opt_bool(v, "underline", false) { s.push_str("<w:u w:val=\"single\"/>"); }
    if let Some(sz) = opt_font_size(v, "size_pt")? { let hp = sz * 2; s.push_str(&format!("<w:sz w:val=\"{}\"/><w:szCs w:val=\"{}\"/>", hp, hp)); }
    if let Some(col) = validate_color(v, "color")? { s.push_str(&format!("<w:color w:val=\"{}\"/>", col)); }
    Ok(s)
}
fn docx_para_options(v: &Value) -> Result<(String, String, String), String> {
    let mut ppr = String::new(); let mut rpr = String::new();
    if let Some(st) = opt_str(v, "style").filter(|s| !s.trim().is_empty()) {
        let st = bounded_text(st.trim(), "段落样式", 60)?;
        if st.chars().any(|c| c.is_control() || c == '"' || c == '<' || c == '>') { return Err("段落样式名非法".into()); }
        ppr.push_str(&format!("<w:pStyle w:val=\"{}\"/>", xml_escape_attr(&st)));
    }
    if let Some(al) = norm_align(v)? { ppr.push_str(&format!("<w:jc w:val=\"{}\"/>", al)); }
    rpr.push_str(&docx_run_props(v)?);
    Ok((ppr, rpr, String::new()))
}
fn docx_paragraph_xml(text: &str, v: &Value, forced_style: Option<&str>, indent: Option<(u32, u32)>) -> Result<String, String> {
    let text = bounded_text(text, "段落文字", MAX_TEXT_CHARS)?;
    let (mut ppr, rpr, _) = docx_para_options(v)?;
    if let Some(st) = forced_style { if !st.is_empty() { ppr.push_str(&format!("<w:pStyle w:val=\"{}\"/>", st)); } }
    if let Some((left, hanging)) = indent { ppr.push_str(&format!("<w:ind w:left=\"{}\" w:hanging=\"{}\"/>", left, hanging)); }
    let mut out = String::from("<w:p>");
    if !ppr.is_empty() { out.push_str("<w:pPr>"); out.push_str(&ppr); out.push_str("</w:pPr>"); }
    if !text.is_empty() {
        let parts: Vec<&str> = text.split('\n').collect();
        for (i, part) in parts.iter().enumerate() {
            if i > 0 { out.push_str("<w:r><w:br/></w:r>"); }
            out.push_str("<w:r>"); if !rpr.is_empty() { out.push_str("<w:rPr>"); out.push_str(&rpr); out.push_str("</w:rPr>"); }
            out.push_str("<w:t xml:space=\"preserve\">"); out.push_str(&xml_text(part)); out.push_str("</w:t></w:r>");
        }
    }
    out.push_str("</w:p>"); Ok(out)
}
fn scalar_text(v: &Value) -> Result<String, String> {
    let s = match v { Value::Null => String::new(), Value::String(s) => s.clone(), Value::Number(n) => n.to_string(), Value::Bool(b) => b.to_string(), _ => return Err("表格单元格必须是文本、数字、布尔或 null".into()) };
    bounded_text(&s, "表格单元格", 3000)
}
fn docx_table_xml(v: &Value) -> Result<String, String> {
    let rows = v.get("rows").and_then(|x| x.as_array()).ok_or_else(|| "table.rows 必须是数组（行的数组）".to_string())?;
    if rows.is_empty() { return Err("table.rows 不能为空".into()); }
    if rows.len() > MAX_TABLE_ROWS { return Err(format!("表格最多 {} 行", MAX_TABLE_ROWS)); }
    let header = opt_bool(v, "header", false);
    let mut table: Vec<Vec<String>> = Vec::new(); let mut cols = 0usize;
    for r in rows {
        let arr = r.as_array().ok_or_else(|| "table.rows 的每一行必须是数组".to_string())?;
        if arr.len() > MAX_TABLE_COLS { return Err(format!("表格最多 {} 列", MAX_TABLE_COLS)); }
        cols = cols.max(arr.len());
        let mut cells = Vec::new(); for c in arr { cells.push(scalar_text(c)?); } table.push(cells);
    }
    if cols == 0 { return Err("表格至少要有 1 列".into()); }
    let mut widths = vec![(9000 / cols as u64).max(400); cols];
    if let Some(arr) = v.get("col_widths").and_then(|x| x.as_array()) {
        if arr.len() != cols { return Err("col_widths 数量必须与列数一致".into()); }
        for (i, x) in arr.iter().enumerate() { let w = x.as_u64().ok_or_else(|| "col_widths 必须是正整数（twips）".to_string())?; if w == 0 || w > 20000 { return Err("col_widths 每列宽度需在 1–20000 twips".into()); } widths[i] = w; }
    }
    let mut out = String::from("<w:tbl><w:tblPr><w:tblStyle w:val=\"TableGrid\"/><w:tblW w:w=\"0\" w:type=\"auto\"/><w:tblBorders>");
    for side in ["top", "left", "bottom", "right", "insideH", "insideV"] { out.push_str(&format!("<w:{} w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"auto\"/>", side)); }
    out.push_str("</w:tblBorders><w:tblCellMar><w:top w:w=\"60\" w:type=\"dxa\"/><w:left w:w=\"100\" w:type=\"dxa\"/><w:bottom w:w=\"60\" w:type=\"dxa\"/><w:right w:w=\"100\" w:type=\"dxa\"/></w:tblCellMar></w:tblPr><w:tblGrid>");
    for w in &widths { out.push_str(&format!("<w:gridCol w:w=\"{}\"/>", w)); } out.push_str("</w:tblGrid>");
    for (ri, row) in table.iter().enumerate() {
        out.push_str("<w:tr>"); if ri == 0 && header { out.push_str("<w:trPr><w:tblHeader/></w:trPr>"); }
        for ci in 0..cols {
            let text = row.get(ci).map(|s| s.as_str()).unwrap_or("");
            let shade = if ri == 0 && header { "<w:shd w:val=\"clear\" w:color=\"auto\" w:fill=\"D9E2F3\"/>" } else { "" };
            let bold = if ri == 0 && header { "<w:rPr><w:b/><w:bCs/></w:rPr>" } else { "" };
            out.push_str(&format!("<w:tc><w:tcPr><w:tcW w:w=\"{}\" w:type=\"dxa\"/>{}</w:tcPr><w:p>", widths[ci], shade));
            if !text.is_empty() { let parts: Vec<&str> = text.split('\n').collect(); for (i, part) in parts.iter().enumerate() { if i > 0 { out.push_str("<w:r><w:br/></w:r>"); } out.push_str("<w:r>"); out.push_str(bold); out.push_str("<w:t xml:space=\"preserve\">"); out.push_str(&xml_text(part)); out.push_str("</w:t></w:r>"); } }
            out.push_str("</w:p></w:tc>");
        }
        out.push_str("</w:tr>");
    }
    out.push_str("</w:tbl><w:p/>"); Ok(out)
}
fn docx_blocks_xml(blocks: &[Value], store: &Store, ws: &str, media: &mut DocxMedia) -> Result<Vec<String>, String> {
    if blocks.len() > MAX_DOCX_BLOCKS { return Err(format!("docx 块数超过上限（最多 {}）", MAX_DOCX_BLOCKS)); }
    let mut out = Vec::new(); let mut budget = 0usize;
    for (i, b) in blocks.iter().enumerate() {
        let ty = b.get("type").and_then(|x| x.as_str()).ok_or_else(|| format!("blocks[{}].type 缺失", i))?;
        let piece = match ty {
            "heading" => {
                let text = opt_str(b, "text").ok_or_else(|| format!("blocks[{}].text 缺失", i))?;
                let level = b.get("level").and_then(|x| x.as_u64()).unwrap_or(1); if !(1..=6).contains(&level) { return Err(format!("blocks[{}].level 必须在 1–6", i)); }
                docx_paragraph_xml(text, b, Some(&format!("Heading{}", level)), None)?
            }
            "paragraph" => { let text = opt_str(b, "text").ok_or_else(|| format!("blocks[{}].text 缺失", i))?; docx_paragraph_xml(text, b, None, None)? }
            "list" => {
                let items = b.get("items").and_then(|x| x.as_array()).ok_or_else(|| format!("blocks[{}].items 必须是数组", i))?;
                if items.is_empty() { return Err(format!("blocks[{}].items 不能为空", i)); }
                if items.len() > MAX_DOCX_BLOCKS { return Err("列表项过多".into()); }
                let ordered = opt_bool(b, "ordered", false); let mut s = String::new();
                for (j, it) in items.iter().enumerate() {
                    let (txt, level) = if let Some(o) = it.as_object() { (o.get("text").and_then(|x| x.as_str()).ok_or_else(|| format!("blocks[{}].items[{}].text 缺失", i, j))?, o.get("level").and_then(|x| x.as_u64()).unwrap_or(0)) }
                    else { (it.as_str().ok_or_else(|| format!("blocks[{}].items[{}] 必须是字符串或 {{text,level}}", i, j))?, 0) };
                    if level > 4 { return Err("列表 level 最多 0–4".into()); }
                    let prefix = if ordered { format!("{}. ", j + 1) } else { "• ".to_string() };
                    let left = 720 * (level as u32 + 1); let mut opts_map = Map::new(); if let Some(o) = b.as_object() { for (k, val) in o { if k != "items" && k != "ordered" && k != "type" && k != "level" { opts_map.insert(k.clone(), val.clone()); } } }
                    let opts_val = Value::Object(opts_map);
                    s.push_str(&docx_paragraph_xml(&(prefix + txt), &opts_val, None, Some((left, 360)))?);
                }
                s
            }
            "table" => docx_table_xml(b)?,
            "image" => {
                let p = opt_str(b, "path").ok_or_else(|| format!("blocks[{}].path 缺失", i))?;
                let run = media.add_image(store, ws, p, b.get("width").and_then(|x| x.as_u64()), b.get("height").and_then(|x| x.as_u64()))?;
                let mut s = format!("<w:p><w:pPr><w:jc w:val=\"center\"/></w:pPr>{}</w:p>", run);
                if let Some(cap) = opt_str(b, "caption").filter(|s| !s.trim().is_empty()) {
                    let mut cm = Map::new(); cm.insert("italic".into(), Value::Bool(true)); cm.insert("align".into(), Value::String("center".into())); cm.insert("color".into(), Value::String("666666".into())); cm.insert("size_pt".into(), Value::Number(9.into()));
                    s.push_str(&docx_paragraph_xml(&format!("图：{}", bounded_text(cap, "图注", 1000)?), &Value::Object(cm), None, None)?);
                }
                s
            }
            "page_break" => "<w:p><w:r><w:br w:type=\"page\"/></w:r></w:p>".to_string(),
            other => return Err(format!("blocks[{}] 不支持的类型：{}（支持 heading/paragraph/list/table/image/page_break）", i, other)),
        };
        budget += piece.len(); if budget > 4 * 1024 * 1024 { return Err("文档内容过大（超过 4MB 文本限制）".into()); }
        out.push(piece);
    }
    Ok(out)
}

fn docx_styles_xml() -> String {
    let mut s = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<w:styles xmlns:w=\"");
    s.push_str(NS_W); s.push_str("\">");
    s.push_str("<w:docDefaults><w:rPrDefault><w:rPr><w:rFonts w:ascii=\"Calibri\" w:hAnsi=\"Calibri\" w:eastAsia=\"Microsoft YaHei\" w:cs=\"Calibri\"/><w:sz w:val=\"22\"/><w:szCs w:val=\"22\"/></w:rPr></w:rPrDefault><w:pPrDefault><w:pPr><w:spacing w:after=\"120\" w:line=\"276\" w:lineRule=\"auto\"/></w:pPr></w:pPrDefault></w:docDefaults>");
    s.push_str("<w:style w:type=\"paragraph\" w:default=\"1\" w:styleId=\"Normal\"><w:name w:val=\"Normal\"/><w:qFormat/></w:style>");
    s.push_str("<w:style w:type=\"paragraph\" w:styleId=\"Title\"><w:name w:val=\"Title\"/><w:basedOn w:val=\"Normal\"/><w:next w:val=\"Normal\"/><w:qFormat/><w:pPr><w:spacing w:before=\"240\" w:after=\"240\"/><w:jc w:val=\"center\"/></w:pPr><w:rPr><w:b/><w:sz w:val=\"56\"/><w:szCs w:val=\"56\"/></w:rPr></w:style>");
    for lvl in 1..=6u32 {
        let (sz, col) = match lvl { 1 => (36, "1F3864"), 2 => (30, "1F4E79"), 3 => (26, "2E5395"), 4 => (24, "2E5395"), _ => (22, "2E5395") };
        s.push_str(&format!("<w:style w:type=\"paragraph\" w:styleId=\"Heading{}\"><w:name w:val=\"heading {}\"/><w:basedOn w:val=\"Normal\"/><w:next w:val=\"Normal\"/><w:qFormat/><w:pPr><w:keepNext/><w:spacing w:before=\"240\" w:after=\"120\"/><w:outlineLvl w:val=\"{}\"/></w:pPr><w:rPr><w:b/><w:bCs/><w:color w:val=\"{}\"/><w:sz w:val=\"{}\"/><w:szCs w:val=\"{}\"/></w:rPr></w:style>", lvl, lvl, lvl - 1, col, sz, sz));
    }
    s.push_str("<w:style w:type=\"paragraph\" w:styleId=\"Quote\"><w:name w:val=\"Quote\"/><w:basedOn w:val=\"Normal\"/><w:qFormat/><w:pPr><w:ind w:left=\"480\" w:right=\"480\"/></w:pPr><w:rPr><w:i/><w:color w:val=\"595959\"/></w:rPr></w:style>");
    s.push_str("<w:style w:type=\"table\" w:default=\"1\" w:styleId=\"TableNormal\"><w:name w:val=\"Normal Table\"/><w:tblPr><w:tblInd w:w=\"0\" w:type=\"dxa\"/><w:tblCellMar><w:top w:w=\"0\" w:type=\"dxa\"/><w:left w:w=\"108\" w:type=\"dxa\"/><w:bottom w:w=\"0\" w:type=\"dxa\"/><w:right w:w=\"108\" w:type=\"dxa\"/></w:tblCellMar></w:tblPr></w:style>");
    s.push_str("<w:style w:type=\"table\" w:styleId=\"TableGrid\"><w:name w:val=\"Table Grid\"/><w:basedOn w:val=\"TableNormal\"/><w:tblPr><w:tblBorders><w:top w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"808080\"/><w:left w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"808080\"/><w:bottom w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"808080\"/><w:right w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"808080\"/><w:insideH w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"808080\"/><w:insideV w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"808080\"/></w:tblBorders></w:tblPr></w:style>");
    s.push_str("</w:styles>"); s
}
fn docx_content_types(media: &DocxMedia) -> String {
    let mut s = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/>");
    if media.exts.contains("png") { s.push_str("<Default Extension=\"png\" ContentType=\"image/png\"/>"); }
    if media.exts.contains("jpeg") { s.push_str("<Default Extension=\"jpeg\" ContentType=\"image/jpeg\"/>"); }
    s.push_str("<Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml\"/><Override PartName=\"/word/styles.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml\"/><Override PartName=\"/docProps/core.xml\" ContentType=\"application/vnd.openxmlformats-package.core-properties+xml\"/><Override PartName=\"/docProps/app.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.extended-properties+xml\"/></Types>"); s
}
fn docx_root_rels() -> String { "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"word/document.xml\"/><Relationship Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties\" Target=\"docProps/core.xml\"/><Relationship Id=\"rId3\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/extended-properties\" Target=\"docProps/app.xml\"/></Relationships>".to_string() }
fn docx_document_rels(media: &DocxMedia) -> String {
    let mut s = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles\" Target=\"styles.xml\"/>"); for r in &media.rels { s.push_str(r); } s.push_str("</Relationships>"); s
}
fn docx_document_xml(blocks_xml: &[String]) -> String {
    let body = if blocks_xml.is_empty() { "<w:p/>".to_string() } else { blocks_xml.join("") };
    format!("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<w:document xmlns:w=\"{}\" xmlns:r=\"{}\" xmlns:wp=\"{}\" xmlns:a=\"{}\" xmlns:pic=\"{}\"><w:body>{}<w:sectPr><w:pgSz w:w=\"11906\" w:h=\"16838\"/><w:pgMar w:top=\"1440\" w:right=\"1440\" w:bottom=\"1440\" w:left=\"1440\" w:header=\"720\" w:footer=\"720\" w:gutter=\"0\"/></w:sectPr></w:body></w:document>", NS_W, NS_R, NS_WP, NS_A, NS_PIC, body)
}
fn core_props_xml(title: &str) -> String {
    let now = chrono_like_now();
    format!("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<cp:coreProperties xmlns:cp=\"http://schemas.openxmlformats.org/package/2006/metadata/core-properties\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\" xmlns:dcterms=\"http://purl.org/dc/terms/\" xmlns:dcmitype=\"http://purl.org/dc/dcmitype/\" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\"><dc:title>{}</dc:title><dc:creator>Qingzhou</dc:creator><cp:lastModifiedBy>Qingzhou</cp:lastModifiedBy><dcterms:created xsi:type=\"dcterms:W3CDTF\">{}</dcterms:created><dcterms:modified xsi:type=\"dcterms:W3CDTF\">{}</dcterms:modified></cp:coreProperties>", xml_escape_text(title), now, now)
}
fn app_props_xml(app: &str) -> String { format!("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Properties xmlns=\"http://schemas.openxmlformats.org/officeDocument/2006/extended-properties\" xmlns:vt=\"http://schemas.openxmlformats.org/officeDocument/2006/docPropsVTypes\"><Application>Qingzhou Office ({})</Application><DocSecurity>0</DocSecurity><ScaleCrop>false</ScaleCrop></Properties>", xml_escape_text(app)) }
fn chrono_like_now() -> String {
    // 只用于文档元数据的 UTC 时间（不引入 chrono）
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let days = secs / 86400; let rem = secs % 86400; let (h, mi, s) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    let z = days as i64 + 719468; let era = if z >= 0 { z } else { z - 146096 } / 146097; let doe = (z - era * 146097) as u64; let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365; let y = yoe as i64 + era * 400; let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); let mp = (5 * doy + 2) / 153; let d = doy - (153 * mp + 2) / 5 + 1; let m = if mp < 10 { mp + 3 } else { mp - 9 }; let y = if m <= 2 { y + 1 } else { y };
    format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z", y, m, d, h, mi, s)
}

fn ensure_parent_dir(store: &Store, ws: &str, rel: &str) -> Result<PathBuf, String> {
    let p = store.resolve_ws_in(ws, rel)?;
    if let Some(par) = p.parent() { fs::create_dir_all(par).map_err(|e| format!("创建目录失败：{}", e))?; }
    Ok(p)
}
fn office_backup_existing(store: &Store, path: &std::path::Path, rel: &str) {
    let Ok(data) = fs::read(path) else { return; };
    let dir = store.root().join("backups").join("office"); let _ = fs::create_dir_all(&dir);
    let name: String = rel.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' { c } else { '_' }).collect();
    let short: String = name.chars().rev().take(80).collect::<String>().chars().rev().collect();
    let file = format!("{}-{}-{}.bak", short, crate::store::now_ts(), crate::store::new_id("bk"));
    let _ = fs::write(dir.join(file), data);
}
fn write_workspace_atomic(store: &Store, ws: &str, rel: &str, bytes: &[u8], backup: bool) -> Result<(), String> {
    if bytes.len() > OFFICE_MAX_BYTES { return Err("生成的文档超过 20MB 上限".into()); }
    let p = ensure_parent_dir(store, ws, rel)?;
    if backup && p.exists() { office_backup_existing(store, &p, rel); }
    let tmp = p.with_file_name(format!(".{}.qz-{}.tmp", p.file_name().and_then(|x| x.to_str()).unwrap_or("office"), crate::store::new_id("tmp")));
    fs::write(&tmp, bytes).map_err(|e| format!("写入临时文档失败：{}", e))?;
    if let Err(e) = fs::rename(&tmp, &p) { let _ = fs::remove_file(&tmp); return Err(format!("替换文档失败：{}", e)); }
    Ok(())
}

fn docx_create(store: &Store, ws: &str, args: &Value) -> Result<Value, String> {
    let path = req_str(args, "path")?.trim().to_string(); bounded_text(&path, "path", 240)?;
    if kind_of(&path) != Some(OfficeKind::Docx) { return Err("路径必须以 .docx 结尾".into()); }
    let blocks = args.get("blocks").and_then(|x| x.as_array()).ok_or_else(|| "docx 创建需要 blocks 数组".to_string())?;
    let target = store.resolve_ws_in(ws, &path)?;
    let overwrite = opt_bool(args, "overwrite", false);
    if target.exists() && !overwrite { return Err(format!("文件已存在：{}（如需覆盖请传 overwrite=true，或改用 office_edit）", path)); }
    let mut media = DocxMedia::new(2, 1);
    let mut pieces = Vec::new();
    if let Some(title) = opt_str(args, "title").filter(|s| !s.trim().is_empty()) {
        let mut tv = Map::new(); tv.insert("style".into(), Value::String("Title".into())); tv.insert("bold".into(), Value::Bool(true)); pieces.push(docx_paragraph_xml(bounded_text(title, "标题", 2000)?.as_str(), &Value::Object(tv), Some("Title"), None)?);
    }
    pieces.extend(docx_blocks_xml(blocks, store, ws, &mut media)?);
    let doc = docx_document_xml(&pieces);
    // 建包前先确保解析器能读回
    parse_xml(doc.as_bytes(), 400_000).map_err(|e| format!("生成的 document.xml 无效：{}", e))?;
    let doc_title = opt_str(args, "title").unwrap_or("").to_string();
    let mut parts: Vec<(String, Vec<u8>)> = vec![
        ("[Content_Types].xml".into(), docx_content_types(&media).into_bytes()),
        ("_rels/.rels".into(), docx_root_rels().into_bytes()),
        ("docProps/core.xml".into(), core_props_xml(&doc_title).into_bytes()),
        ("docProps/app.xml".into(), app_props_xml("Word").into_bytes()),
        ("word/document.xml".into(), doc.into_bytes()),
        ("word/styles.xml".into(), docx_styles_xml().into_bytes()),
        ("word/_rels/document.xml.rels".into(), docx_document_rels(&media).into_bytes()),
    ];
    for (n, b) in &media.media { parts.push((n.clone(), b.clone())); }
    let bytes = write_zip(&parts)?;
    validate_office_package(&bytes, OfficeKind::Docx)?;
    write_workspace_atomic(store, ws, &path, &bytes, overwrite)?;
    Ok(json!({"ok": true, "path": path, "format": "docx", "bytes": bytes.len(), "blocks": blocks.len(), "images": media.media.len()}))
}

fn docx_para_text(n: &XNode) -> String {
    let mut o = String::new(); fn walk(n: &XNode, o: &mut String) { for c in &n.children { match c { XChild::Text(t) => { if local(&n.name) == "t" { o.push_str(t); } }, XChild::Node(x) => { match local(&x.name) { "tab" => o.push('\t'), "br" | "cr" => o.push('\n'), "delText" => {}, _ => walk(x, o) } } } } }
    for c in &n.children { if let XChild::Node(x) = c { match local(&x.name) { "r" | "hyperlink" | "ins" | "smartTag" | "sdtContent" | "fldSimple" | "dir" | "bdo" => walk(x, &mut o), _ => {} } } }
    // 上面 walk(n) 会把非 t 文本也抓进来吗？walk 只在节点名为 t 时收文本，且对 node 递归；为简洁重走一遍只收 w:t/w:tab/w:br
    let _ = &mut o; let mut out = String::new(); fn w2(n: &XNode, out: &mut String) { for c in &n.children { match c { XChild::Text(t) => { if local(&n.name) == "t" { out.push_str(t); } }, XChild::Node(x) => { match local(&x.name) { "tab" => out.push('\t'), "br" | "cr" => out.push('\n'), "delText" | "instrText" => {}, _ => w2(x, out) } } } } } w2(n, &mut out); out
}
fn count_desc_local(n: &XNode, want: &str) -> usize { let mut k = 0; for c in &n.children { if let XChild::Node(x) = c { if local(&x.name) == want { k += 1; } k += count_desc_local(x, want); } } k }
fn docx_collect_paras(n: &XNode, out: &mut Vec<Value>, styles_used: &mut HashMap<String, u32>) {
    for c in &n.children { let XChild::Node(x) = c else { continue; }; match local(&x.name) {
        "p" => {
            let ppr = child_nodes(x, "pPr").first().copied();
            let style = ppr.and_then(|p| child_nodes(p, "pStyle").first().copied()).and_then(|s| attrs_get(s, "val")).unwrap_or("Normal").to_string();
            let is_list = ppr.map(|p| !child_nodes(p, "numPr").is_empty()).unwrap_or(false);
            *styles_used.entry(style.clone()).or_insert(0) += 1;
            out.push(json!({"style": if is_list { format!("{} (list)", style) } else { style }, "text": docx_para_text(x)}));
        }
        "tbl" => {}
        "sdt" | "sdtContent" | "customXml" | "smartTag" | "ins" | "del" => docx_collect_paras(x, out, styles_used),
        _ => {}
    } }
}
fn docx_cell_text(tc: &XNode) -> String {
    let mut parts = Vec::new(); for p in child_nodes(tc, "p") { let t = docx_para_text(p); parts.push(t); }
    parts.join("\n").trim_end_matches('\n').to_string()
}
fn docx_collect_tables(n: &XNode, out: &mut Vec<Value>) {
    for c in &n.children { let XChild::Node(x) = c else { continue; }; match local(&x.name) {
        "tbl" => {
            let mut rows_out = Vec::new(); let mut total = 0usize; let mut cols = 0usize; let mut truncated = false;
            for tr in child_nodes(x, "tr") { total += 1; let mut row = Vec::new(); for tc in child_nodes(tr, "tc") { cols = cols.max(row.len() + 1 + child_nodes(tc, "tc").len() - child_nodes(tc, "tc").len()); let t = docx_cell_text(tc); row.push(if t.chars().count() > 300 { t.chars().take(300).collect::<String>() + "…" } else { t }); } if rows_out.len() < 30 { rows_out.push(row); } else { truncated = true; } }
            let mx = rows_out.iter().map(|r: &Vec<String>| r.len()).max().unwrap_or(0);
            for row in rows_out.iter_mut() { if row.len() > 20 { row.truncate(20); truncated = true; } if row.len() < mx { row.resize(mx.min(20), String::new()); } }
            out.push(json!({"rows_total": total, "rows_preview": rows_out, "rows_truncated": truncated || total > 30}));
        }
        "sdt" | "sdtContent" => docx_collect_tables(x, out),
        _ => {}
    } }
}
fn docx_media_list(parts: &[(String, Vec<u8>)]) -> Vec<Value> {
    let mut v: Vec<Value> = parts.iter().filter(|(n, _)| n.starts_with("word/media/") && !n.ends_with('/')).map(|(n, b)| json!({"name": n.rsplit('/').next().unwrap_or(n), "bytes": b.len()})).collect(); v.sort_by(|a, b| a["name"].as_str().unwrap_or("").cmp(b["name"].as_str().unwrap_or(""))); v
}
fn docx_styles_info(parts: &[(String, Vec<u8>)]) -> (Vec<String>, HashMap<String, String>) {
    // (已定义样式名, styleId -> name)
    let mut names = Vec::new(); let mut map = HashMap::new();
    if let Some(b) = zip_get(parts, "word/styles.xml") { if let Ok(root) = parse_xml(b, 120_000) { for st in child_nodes(&root, "style") { let Some(id) = attrs_get(st, "styleId") else { continue; }; let name = child_nodes(st, "name").first().and_then(|x| attrs_get(x, "val")).unwrap_or(id).to_string(); map.insert(id.to_string(), name); } } }
    for (_, name) in &map { if names.len() < 60 { names.push(name.clone()); } }
    (names, map)
}
fn read_docx_data(parts: &[(String, Vec<u8>)], offset: usize, limit: usize) -> Result<Value, String> {
    let doc = parse_part(parts, "word/document.xml", 500_000)?;
    let body = child_nodes(&doc, "body").first().copied().ok_or_else(|| "Word 文档缺少 body".to_string())?;
    let mut paras = Vec::new(); let mut used = HashMap::new(); docx_collect_paras(body, &mut paras, &mut used);
    let mut tables = Vec::new(); docx_collect_tables(body, &mut tables);
    let (available_style_names, style_map) = docx_styles_info(parts);
    let total = paras.len(); let limit = limit.clamp(1, 200); let start = offset.min(total);
    let mut slice = Vec::new(); for i in start..total.min(start + limit) { let mut it = paras[i].clone(); let style = it["style"].as_str().unwrap_or("Normal").trim_end_matches(" (list)").to_string(); if let Some(obj) = it.as_object_mut() { obj.insert("index".into(), json!(i)); obj.insert("style_name".into(), json!(style_map.get(&style).cloned().unwrap_or(style.clone()))); } let txt = it["text"].as_str().unwrap_or("").to_string(); if txt.chars().count() > 2000 { if let Some(obj) = it.as_object_mut() { obj.insert("text".into(), json!(txt.chars().take(2000).collect::<String>() + "…")); obj.insert("text_truncated".into(), json!(true)); } } slice.push(it); }
    let blips = count_desc_local(&doc, "blip");
    let media = docx_media_list(parts);
    let styles_used: Vec<Value> = { let mut v: Vec<_> = used.into_iter().map(|(k, n)| json!({"style": k, "paragraphs": n})).collect(); v.sort_by(|a, b| b["paragraphs"].as_u64().unwrap_or(0).cmp(&a["paragraphs"].as_u64().unwrap_or(0))); v };
    let title = zip_get(parts, "docProps/core.xml").and_then(|b| parse_xml(b, 2000).ok()).and_then(|r| child_nodes(&r, "title").first().map(|x| descendant_text(x))).unwrap_or_default();
    Ok(json!({"format": "docx", "title": title, "paragraph_total": total, "paragraphs": slice, "paragraph_offset": start, "paragraph_limit": limit, "has_more_paragraphs": start + slice_len_hint(&start, &total, limit) < total, "next_paragraph_offset": if start + slice.len() < total { Some(start + slice.len()) } else { None }, "tables": tables, "image_count": media.len(), "image_refs": blips, "images": media, "styles_used": styles_used, "available_styles": available_style_names, "notes": ["docx 以段落/表格文本读取；页眉页脚、批注、修订删除内容不纳入正文", "复杂排版/文本框/域代码仅保证未改部分原样保留"]}))
}
fn slice_len_hint(_start: &usize, _total: &usize, _limit: usize) -> usize { _limit }

fn docx_edit(store: &Store, ws: &str, path: &str, ops: &[Value]) -> Result<Value, String> {
    let target = store.resolve_ws_in(ws, path)?; let bytes = fs::read(&target).map_err(|e| format!("读取文档失败：{}", e))?; if bytes.len() > OFFICE_MAX_BYTES { return Err("文档超过 20MB 上限".into()); }
    validate_office_package(&bytes, OfficeKind::Docx)?;
    let mut parts = read_zip(&bytes, OFFICE_MAX_UNZIP, OFFICE_MAX_ENTRIES)?;
    let mut doc = parse_part(&parts, "word/document.xml", 500_000)?;
    let root_prefix = doc.name.split(':').next().unwrap_or("w").to_string();
    ensure_ns(&mut doc, &root_prefix, NS_W); if root_prefix == "w" { ensure_ns(&mut doc, "r", NS_R); ensure_ns(&mut doc, "wp", NS_WP); ensure_ns(&mut doc, "a", NS_A); ensure_ns(&mut doc, "pic", NS_PIC); }
    // 现有 rels/media 序号
    let old_rels = zip_get(&parts, "word/_rels/document.xml.rels").map(|b| String::from_utf8_lossy(b).into_owned()).unwrap_or_default();
    let mut max_rid = 0usize; for seg in old_rels.split("Id=\"rId") { if let Some(end) = seg.find('"') { if let Ok(n) = seg[..end].parse::<usize>() { max_rid = max_rid.max(n); } } }
    let mut used_media: HashSet<String> = parts.iter().map(|(n, b)| (n.clone(), b.len())).map(|(n, _)| n).collect();
    let mut next_media = 1usize; while used_media.contains(&format!("word/media/image{}.png", next_media)) || used_media.contains(&format!("word/media/image{}.jpeg", next_media)) || used_media.contains(&format!("word/media/image{}.jpg", next_media)) { next_media += 1; }
    let mut media = DocxMedia::new(max_rid + 1, next_media);
    let mut applied = Vec::new(); let mut appended_runs: Vec<String> = Vec::new();
    // 找到 body 子节点路径
    let mut body_path: Option<Vec<usize>> = None;
    { fn find(n: &XNode, path: &mut Vec<usize>, out: &mut Option<Vec<usize>>) { if out.is_some() { return; } for (i, c) in n.children.iter().enumerate() { if let XChild::Node(x) = c { path.push(i); if local(&x.name) == "body" { *out = Some(path.clone()); } else { find(x, path, out); } path.pop(); if out.is_some() { return; } } } } find(&doc, &mut Vec::new(), &mut body_path); }
    let body_path = body_path.ok_or_else(|| "Word 文档缺少 body".to_string())?;
    fn docx_para_paths(n: &XNode, path: &mut Vec<usize>, out: &mut Vec<Vec<usize>>) {
        for (i, c) in n.children.iter().enumerate() { if let XChild::Node(x) = c { path.push(i); match local(&x.name) { "p" => out.push(path.clone()), "tbl" => {}, "sdt" | "sdtContent" | "customXml" | "smartTag" | "ins" | "del" => docx_para_paths(x, path, out), _ => {} } path.pop(); } }
    }
    let mut pending_blocks: Vec<Value> = Vec::new();
    for (oi, op) in ops.iter().enumerate() {
        let o = op.get("op").and_then(|x| x.as_str()).ok_or_else(|| format!("ops[{}].op 缺失", oi))?;
        if !pending_blocks.is_empty() && !matches!(o, "append_blocks" | "append_block" | "append_paragraph" | "append_heading" | "append_list" | "append_table" | "append_image" | "page_break") {
            let pieces = docx_blocks_xml(&pending_blocks, store, ws, &mut media)?; pending_blocks.clear();
            let body = node_by_path_mut(&mut doc, &body_path).ok_or("body 路径失效")?;
            for xml in pieces { let frag = parse_fragment_docx(&xml)?; let insert_at = body.children.iter().position(|c| matches!(c, XChild::Node(n) if local(&n.name) == "sectPr")).unwrap_or(body.children.len()); for (j, c) in frag.into_iter().enumerate() { body.children.insert(insert_at + j, c); } }
        }
        match o {
            "append_blocks" | "append_block" => { let arr: Vec<Value> = if let Some(a) = op.get("blocks").and_then(|x| x.as_array()) { a.clone() } else if let Some(b) = op.get("block") { vec![b.clone()] } else { return Err(format!("ops[{}].blocks 必须是数组", oi)); }; let n = arr.len(); pending_blocks.extend(arr.into_iter()); applied.push(json!({"op": o, "blocks": n})); }
            "append_paragraph" => { let mut v = op.clone(); v["type"] = json!("paragraph"); pending_blocks.push(v); applied.push(json!({"op": o})); }
            "append_heading" => { let mut v = op.clone(); v["type"] = json!("heading"); pending_blocks.push(v); applied.push(json!({"op": o})); }
            "append_list" => { let mut v = op.clone(); v["type"] = json!("list"); pending_blocks.push(v); applied.push(json!({"op": o})); }
            "append_table" => { let mut v = op.clone(); v["type"] = json!("table"); pending_blocks.push(v); applied.push(json!({"op": o})); }
            "append_image" => { let mut v = op.clone(); v["type"] = json!("image"); pending_blocks.push(v); applied.push(json!({"op": o})); }
            "page_break" => { pending_blocks.push(json!({"type": "page_break"})); applied.push(json!({"op": o})); }
            "update_paragraph" => {
                let idx = op.get("index").and_then(|x| x.as_u64()).ok_or_else(|| format!("ops[{}].index 必须是非负整数（来自 office_read 的 paragraph index）", oi))? as usize;
                let text = op.get("text").and_then(|x| x.as_str()).ok_or_else(|| format!("ops[{}].text 缺失", oi))?;
                let mut paths = Vec::new(); { let body_ref = node_by_path_mut(&mut doc, &body_path).ok_or("body 路径失效")?; docx_para_paths(body_ref, &mut Vec::new(), &mut paths); }
                let path = { let mut p = body_path.clone(); p.extend(paths.get(idx).ok_or_else(|| format!("段落 index {} 不存在（总数 {}）", idx, paths.len()))?.iter()); p };
                let prev_style: Option<String> = { let n = node_by_path_mut(&mut doc, &path).ok_or("段落路径失效")?; let ppr = child_nodes(n, "pPr").first().copied(); ppr.and_then(|p| child_nodes(p, "pStyle").first().copied()).and_then(|s| attrs_get(s, "val")).map(|s| s.to_string()) };
                let mut ve = op.clone(); if ve.get("style").is_none() { if let Some(st) = &prev_style { ve["style"] = json!(st); } }
                let xml = docx_paragraph_xml(text, &ve, None, None)?; let frag = parse_fragment_docx(&xml)?; let newnode = frag.into_iter().find_map(|c| if let XChild::Node(n) = c { Some(n) } else { None }).ok_or("构建段落失败")?;
                let n = node_by_path_mut(&mut doc, &path).ok_or("段落路径失效")?; *n = newnode; applied.push(json!({"op": o, "index": idx}));
            }
            "replace_text" => {
                let find = op.get("find").and_then(|x| x.as_str()).ok_or_else(|| format!("ops[{}].find 缺失", oi))?; if find.is_empty() { return Err("replace_text.find 不能为空".into()); }
                let replace = op.get("replace").and_then(|x| x.as_str()).ok_or_else(|| format!("ops[{}].replace 缺失", oi))?; if find.chars().count() > 500 || replace.chars().count() > 2000 { return Err("replace_text 的 find/replace 过长".into()); }
                let all = opt_bool(op, "all", true); let mut count = 0usize;
                fn repl(n: &mut XNode, find: &str, replace: &str, all: bool, count: &mut usize) { for c in &mut n.children { if let XChild::Node(x) = c { if local(&x.name) == "t" { let mut newtxt = String::new(); let mut rest = String::new(); for tc in &x.children { if let XChild::Text(t) = tc { newtxt.push_str(t); } } if newtxt.contains(find) { let mut s = newtxt; loop { if !all && *count > 0 { break; } if let Some(p) = s.find(find) { s = format!("{}{}{}", &s[..p], replace, &s[p + find.len()..]); *count += 1; } else { break; } } x.children = vec![XChild::Text(s)]; } } repl(x, find, replace, all, count); } } }
                repl(&mut doc, find, replace, all, &mut count); if count == 0 { return Err(format!("replace_text 未找到文本「{}」（只替换同一 w:t 文本片段内的内容；被 Word 拆成多个 run 的文字请用 update_paragraph）", find)); } applied.push(json!({"op": o, "replacements": count}));
            }
            other => return Err(format!("ops[{}].op 不支持：{}（docx 支持 append_paragraph/append_heading/append_list/append_table/append_image/append_blocks/page_break/update_paragraph/replace_text）", oi, other)),
        }
    }
    if !pending_blocks.is_empty() {
        let mut pieces = docx_blocks_xml(&pending_blocks, store, ws, &mut media)?; appended_runs.append(&mut pieces);
    }
    if !appended_runs.is_empty() {
        let body = node_by_path_mut(&mut doc, &body_path).ok_or("body 路径失效")?;
        // 插入到 sectPr 前（如果存在），保留节属性在 body 末尾
        let sect_idx = body.children.iter().position(|c| matches!(c, XChild::Node(n) if local(&n.name) == "sectPr"));
        for (k, xml) in appended_runs.iter().enumerate() {
            let frag = parse_fragment_docx(xml)?; let insert_at = if let Some(prev) = body.children.iter().position(|c| matches!(c, XChild::Node(n) if local(&n.name) == "sectPr")) { prev + k } else { body.children.len() };
            for (j, c) in frag.into_iter().enumerate() { body.children.insert(insert_at + j, c); }
            let _ = sect_idx;
        }
    }
    // rels
    if !media.rels.is_empty() || !media.media.is_empty() {
        let mut rels = zip_get(&parts, "word/_rels/document.xml.rels").map(|b| String::from_utf8_lossy(b).into_owned()).unwrap_or_else(|| docx_document_rels(&DocxMedia::new(2, 1)).replace("<Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles\" Target=\"styles.xml\"/>", ""));
        if !rels.contains("xmlns=") { rels = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"></Relationships>".into(); }
        for r in &media.rels { if let Some(i) = rels.rfind("</Relationships>") { rels.insert_str(i, r); } }
        zip_set(&mut parts, "word/_rels/document.xml.rels", rels.into_bytes());
        // content types ensure
        let mut ct = zip_get(&parts, "[Content_Types].xml").map(|b| String::from_utf8_lossy(b).into_owned()).unwrap_or_default();
        if media.exts.contains("png") && !ct.contains("Extension=\"png\"") { if let Some(i) = ct.find("</Types>") { ct.insert_str(i, "<Default Extension=\"png\" ContentType=\"image/png\"/>"); } }
        if media.exts.contains("jpeg") && !ct.contains("Extension=\"jpeg\"") { if let Some(i) = ct.find("</Types>") { ct.insert_str(i, "<Default Extension=\"jpeg\" ContentType=\"image/jpeg\"/>"); } }
        zip_set(&mut parts, "[Content_Types].xml", ct.into_bytes());
        for (n, b) in &media.media { zip_set(&mut parts, n, b.clone()); }
    }
    let new_doc = serialize_xml(&doc); parse_xml(new_doc.as_bytes(), 600_000).map_err(|e| format!("编辑后的 document.xml 无效：{}", e))?;
    zip_set(&mut parts, "word/document.xml", new_doc.into_bytes());
    let new_bytes = write_zip(&parts)?;
    validate_office_package(&new_bytes, OfficeKind::Docx)?;
    write_workspace_atomic(store, ws, path, &new_bytes, true)?;
    Ok(json!({"ok": true, "path": path, "format": "docx", "ops": applied, "bytes": new_bytes.len()}))
}

// ================= XLSX =================
const NS_SS: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
const NS_PKG_REL: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const OFFICE_REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const MAX_XLSX_SHEETS: usize = 50;
const MAX_XLSX_ROWS: usize = 5000;
const MAX_XLSX_COLS: usize = 100;
const MAX_XLSX_CELLS: usize = 50000;

fn col_letters(mut n: usize) -> String { let mut s = String::new(); while n > 0 { let r = (n - 1) % 26; s.insert(0, (b'A' + r as u8) as char); n = (n - 1) / 26; } s }
fn col_number(letters: &str) -> Result<usize, String> {
    let up = letters.trim().trim_matches('$').to_uppercase(); if up.is_empty() || up.len() > 3 || !up.chars().all(|c| c.is_ascii_uppercase()) { return Err(format!("无效的列字母：{}", letters)); }
    let mut n = 0usize; for c in up.chars() { n = n * 26 + (c as u8 - b'A' + 1) as usize; } Ok(n)
}
fn parse_cell_ref(raw: &str) -> Result<(usize, usize), String> {
    let s = raw.trim().replace('$', ""); let mut cut = 0;
    for (i, c) in s.char_indices() { if c.is_ascii_digit() { cut = i; break; } cut = i + c.len_utf8(); }
    if cut == 0 || cut == s.len() { return Err(format!("单元格引用无效：{}（例如 A1、B2）", raw)); }
    let col = col_number(&s[..cut])?; let row: usize = s[cut..].parse().map_err(|_| format!("单元格引用无效：{}", raw))?;
    if row == 0 || row > MAX_XLSX_ROWS || col > MAX_XLSX_COLS { return Err(format!("单元格 {} 超出支持范围（最多 {} 行 × {} 列）", raw, MAX_XLSX_ROWS, MAX_XLSX_COLS)); }
    Ok((row, col))
}
fn fmt_style_id(fmt: &str) -> Result<u32, String> {
    match fmt.trim().to_lowercase().as_str() {
        "" | "general" => Ok(0), "integer" | "int" => Ok(2), "number" => Ok(3), "comma" => Ok(4),
        "percent" => Ok(5), "percent0" => Ok(6), "date" => Ok(7), "text" => Ok(8),
        _ => Err("number_format 只支持 general/integer/number/comma/percent/percent0/date/text".into()),
    }
}
fn fmt_code_of_style(fmt: &str) -> Option<&'static str> {
    match fmt.trim().to_lowercase().as_str() { "general" | "" => Some("General"), "integer" | "int" => Some("0"), "number" => Some("0.00"), "comma" => Some("#,##0.00"), "percent" => Some("0.00%"), "percent0" => Some("0%"), "date" => Some("yyyy-mm-dd"), "text" => Some("@"), _ => None }
}
fn xlsx_styles_xml() -> String {
    let mut s = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<styleSheet xmlns=\"");
    s.push_str(NS_SS); s.push_str("\"><fonts count=\"2\"><font><sz val=\"11\"/><color theme=\"1\"/><name val=\"Calibri\"/><family val=\"2\"/></font><font><b/><sz val=\"11\"/><color theme=\"1\"/><name val=\"Calibri\"/><family val=\"2\"/></font></fonts><fills count=\"3\"><fill><patternFill patternType=\"none\"/></fill><fill><patternFill patternType=\"gray125\"/></fill><fill><patternFill patternType=\"solid\"><fgColor rgb=\"FFD9E2F3\"/><bgColor indexed=\"64\"/></patternFill></fill></fills><borders count=\"2\"><border><left/><right/><top/><bottom/><diagonal/></border><border><left style=\"thin\"><color rgb=\"FF808080\"/></left><right style=\"thin\"><color rgb=\"FF808080\"/></right><top style=\"thin\"><color rgb=\"FF808080\"/></top><bottom style=\"thin\"><color rgb=\"FF808080\"/></bottom><diagonal/></border></borders><cellStyleXfs count=\"1\"><xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\"/></cellStyleXfs><cellXfs count=\"9\"><xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\" xfId=\"0\"/><xf numFmtId=\"0\" fontId=\"1\" fillId=\"2\" borderId=\"1\" xfId=\"0\" applyFont=\"1\" applyFill=\"1\" applyBorder=\"1\" applyAlignment=\"1\"><alignment horizontal=\"center\" vertical=\"center\" wrapText=\"1\"/></xf>");
    for (id, _) in [(1u32, "0"), (2, "0.00"), (4, "#,##0.00"), (10, "0.00%"), (9, "0%"), (14, "yyyy-mm-dd"), (49, "@")] { s.push_str(&format!("<xf numFmtId=\"{}\" fontId=\"0\" fillId=\"0\" borderId=\"0\" xfId=\"0\" applyNumberFormat=\"1\"/>", id)); }
    s.push_str("</cellXfs><cellStyles count=\"1\"><cellStyle name=\"Normal\" xfId=\"0\" builtinId=\"0\"/></cellStyles></styleSheet>"); s
}
fn xlsx_formula_clean(raw: &str) -> Result<String, String> {
    let f = raw.trim().trim_start_matches('=').trim().to_string();
    if f.is_empty() { return Err("formula 不能为空".into()); } if f.chars().count() > 1000 { return Err("formula 过长（最多 1000 字）".into()); }
    if f.chars().any(|c| c.is_control() && c != '\t') { return Err("formula 含控制字符".into()); }
    Ok(f)
}
fn xlsx_cell_xml(ref_: &str, spec: &Value, style_override: Option<u32>, default_style: u32) -> Result<String, String> {
    let mut style = style_override.unwrap_or(default_style);
    let (mut formula, mut val, mut nf): (Option<String>, Value, Option<String>) = (None, Value::Null, None);
    match spec {
        Value::Object(o) => {
            if let Some(f) = o.get("formula") { let fs = f.as_str().ok_or("单元格 formula 必须是字符串")?; formula = Some(xlsx_formula_clean(fs)?); }
            if let Some(v) = o.get("value") { val = v.clone(); }
            if let Some(n) = o.get("number_format").and_then(|x| x.as_str()) { nf = Some(n.to_string()); if let Some(ns) = o.get("number_format") { let _ = ns; } }
            if formula.is_none() { if let Value::String(s) = &val { if s.starts_with('=') && s.len() > 1 { formula = Some(xlsx_formula_clean(s)?); val = Value::Null; } } }
        }
        Value::String(s) if s.starts_with('=') && s.len() > 1 => { formula = Some(xlsx_formula_clean(s)?); }
        other => { val = other.clone(); }
    }
    if let Some(n) = nf { if style_override.is_none() { style = fmt_style_id(&n)?; } }
    if formula.is_none() && val.is_null() { return Ok(String::new()); }
    let mut attrs = format!(" r=\"{}\"", ref_); if style != 0 { attrs.push_str(&format!(" s=\"{}\"", style)); }
    if let Some(f) = formula { return Ok(format!("<c{}><f>{}</f></c>", attrs, xml_text(&f))); }
    match val {
        Value::String(s) => Ok(format!("<c{} t=\"inlineStr\"><is><t xml:space=\"preserve\">{}</t></is></c>", attrs, xml_text(&s))),
        Value::Number(n) => Ok(format!("<c{}><v>{}</v></c>", attrs, n)),
        Value::Bool(b) => Ok(format!("<c{} t=\"b\"><v>{}</v></c>", attrs, if b { 1 } else { 0 })),
        Value::Null => Ok(String::new()),
        _ => Err("单元格值只能是字符串、数字、布尔、null 或 {formula/value/number_format}".into()),
    }
}
fn xlsx_row_xml(row_no: usize, row: &Value, header: bool, default_style: u32) -> Result<String, String> {
    let arr = row.as_array().ok_or_else(|| format!("第 {} 行必须是数组", row_no))?;
    if arr.len() > MAX_XLSX_COLS { return Err(format!("第 {} 行超过 {} 列上限", row_no, MAX_XLSX_COLS)); }
    let mut cells = Vec::new();
    for (ci, v) in arr.iter().enumerate() { let ref_ = format!("{}{}", col_letters(ci + 1), row_no); let style = if header { 1 } else { default_style }; let cx = xlsx_cell_xml(&ref_, v, None, style)?; if !cx.is_empty() { cells.push(cx); } }
    if cells.is_empty() { return Ok(String::new()); }
    Ok(format!("<row r=\"{}\">{}</row>", row_no, cells.join("")))
}
fn xlsx_cols_xml(cols: &Value) -> Result<String, String> {
    let Some(arr) = cols.as_array() else { return Err("columns 必须是数组（列宽数字或 {width}）".into()); };
    if arr.len() > MAX_XLSX_COLS { return Err(format!("columns 最多 {} 列", MAX_XLSX_COLS)); }
    let mut out = String::new();
    for (i, c) in arr.iter().enumerate() {
        let w = if let Some(n) = c.as_f64() { n } else if let Some(n) = c.get("width").and_then(|x| x.as_f64()) { n } else if c.is_null() { continue; } else { return Err(format!("columns[{}] 必须是列宽数字或 {{width}}", i)); };
        if !(1.0..=255.0).contains(&w) { return Err(format!("columns[{}].width 必须在 1–255 之间", i)); }
        out.push_str(&format!("<col min=\"{}\" max=\"{}\" width=\"{}\" customWidth=\"1\"/>", i + 1, i + 1, w));
    }
    Ok(out)
}
fn xlsx_validate_sheet_name(raw: &str) -> Result<String, String> {
    let n = raw.trim(); let count = n.chars().count();
    if count == 0 || count > 31 { return Err("工作表名称必须为 1–31 个字".into()); }
    if n.chars().any(|c| c.is_control() || matches!(c, '[' | ']' | ':' | '*' | '?' | '/' | '\\')) { return Err(format!("工作表名称含非法字符（不能有 []:*?/\\）：{}", n)); }
    if n.starts_with('\'') || n.ends_with('\'') { return Err("工作表名称不能以单引号开头或结尾".into()); }
    Ok(n.to_string())
}
fn xlsx_sheet_xml(rows: Option<&Value>, cols: Option<&Value>, header: bool, cols_free: bool) -> Result<String, String> {
    let mut row_xmls = Vec::new(); let mut dims: Option<(usize, usize, usize, usize)> = None; let mut nrows = 0usize; let mut ncells = 0usize;
    if let Some(rv) = rows { let arr = rv.as_array().ok_or("rows 必须是数组（每行是单元格数组）")?; if arr.len() > MAX_XLSX_ROWS { return Err(format!("工作表行数超过上限（最多 {}）", MAX_XLSX_ROWS)); } nrows = arr.len();
        for (ri, row) in arr.iter().enumerate() {
            let rno = ri + 1; let xml = xlsx_row_xml(rno, row, header && ri == 0, 0)?; if xml.is_empty() { continue; }
            if let Some(a) = row.as_array() { let c = a.len(); ncells += c; if c > 0 { dims = Some(match dims { None => (rno, 1, rno, c), Some((r1, c1, r2, c2)) => (r1.min(rno), c1.min(1), r2.max(rno), c2.max(c)) }); } }
            row_xmls.push(xml);
        }
    }
    if ncells > MAX_XLSX_CELLS { return Err(format!("工作表非空单元格超过上限（最多 {}）", MAX_XLSX_CELLS)); }
    let mut s = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<worksheet xmlns=\"");
    s.push_str(NS_SS); s.push_str("\"><dimension ref=\""); if let Some((r1, c1, r2, c2)) = dims { s.push_str(&format!("{}{}:{}{}", col_letters(c1), r1, col_letters(c2), r2)); } else { s.push_str("A1"); } s.push_str("\"/><sheetViews><sheetView workbookViewId=\"0\"/></sheetViews>");
    if let Some(cv) = cols { let c = xlsx_cols_xml(cv)?; if !c.is_empty() { s.push_str("<cols>"); s.push_str(&c); s.push_str("</cols>"); } }
    s.push_str("<sheetData>"); for r in row_xmls { s.push_str(&r); } s.push_str("</sheetData>");
    if cols_free { s.push_str("<pageMargins left=\"0.7\" right=\"0.7\" top=\"0.75\" bottom=\"0.75\" header=\"0.3\" footer=\"0.3\"/>"); }
    s.push_str("</worksheet>"); Ok(s)
}
fn xlsx_workbook_xml(sheet_names: &[String]) -> String {
    let mut s = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<workbook xmlns=\""); s.push_str(NS_SS); s.push_str("\" xmlns:r=\""); s.push_str(NS_R); s.push_str("\"><bookViews><workbookView xWindow=\"0\" yWindow=\"0\" windowWidth=\"24000\" windowHeight=\"12000\"/></bookViews><sheets>");
    for (i, name) in sheet_names.iter().enumerate() { s.push_str(&format!("<sheet name=\"{}\" sheetId=\"{}\" r:id=\"rId{}\"/>", xml_escape_attr(name), i + 1, i + 2)); }
    s.push_str("</sheets><calcPr calcId=\"191029\" fullCalcOnLoad=\"1\"/></workbook>"); s
}
fn xlsx_workbook_rels(n: usize) -> String {
    let mut s = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\""); s.push_str(NS_PKG_REL); s.push_str("\"><Relationship Id=\"rId1\" Type=\""); s.push_str(OFFICE_REL); s.push_str("/styles\" Target=\"styles.xml\"/>");
    for i in 0..n { s.push_str(&format!("<Relationship Id=\"rId{}\" Type=\"{}/worksheet\" Target=\"worksheets/sheet{}.xml\"/>", i + 2, OFFICE_REL, i + 1)); }
    s.push_str("</Relationships>"); s
}
fn xlsx_content_types(n: usize) -> String {
    let mut s = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/><Override PartName=\"/xl/workbook.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml\"/><Override PartName=\"/xl/styles.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml\"/><Override PartName=\"/docProps/core.xml\" ContentType=\"application/vnd.openxmlformats-package.core-properties+xml\"/><Override PartName=\"/docProps/app.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.extended-properties+xml\"/>");
    for i in 0..n { s.push_str(&format!("<Override PartName=\"/xl/worksheets/sheet{}.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml\"/>", i + 1)); }
    s.push_str("</Types>"); s
}
fn xlsx_root_rels() -> String { format!("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"{}\"><Relationship Id=\"rId1\" Type=\"{}/officeDocument\" Target=\"xl/workbook.xml\"/><Relationship Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties\" Target=\"docProps/core.xml\"/><Relationship Id=\"rId3\" Type=\"{}/extended-properties\" Target=\"docProps/app.xml\"/></Relationships>", NS_PKG_REL, OFFICE_REL, OFFICE_REL) }
fn xlsx_create(store: &Store, ws: &str, args: &Value) -> Result<Value, String> {
    let path = req_str(args, "path")?.trim().to_string(); bounded_text(&path, "path", 240)?;
    if kind_of(&path) != Some(OfficeKind::Xlsx) { return Err("路径必须以 .xlsx 结尾".into()); }
    let sheets = args.get("sheets").and_then(|x| x.as_array()).ok_or("xlsx 创建需要 sheets 数组")?;
    if sheets.is_empty() || sheets.len() > MAX_XLSX_SHEETS { return Err(format!("sheets 数量需为 1–{}", MAX_XLSX_SHEETS)); }
    let target = store.resolve_ws_in(ws, &path)?; let overwrite = opt_bool(args, "overwrite", false);
    if target.exists() && !overwrite { return Err(format!("文件已存在：{}（如需覆盖请传 overwrite=true）", path)); }
    let mut names: Vec<String> = Vec::new(); let mut sheet_xmls: Vec<Vec<u8>> = Vec::new();
    for (i, sh) in sheets.iter().enumerate() {
        let raw_name = if i == 0 && opt_str(sh, "name").map(|s| s.trim().is_empty()).unwrap_or(true) && sheets.iter().all(|s| opt_str(s, "name").map(|x| x.trim().is_empty()).unwrap_or(true)) { format!("Sheet{}", i + 1) } else { opt_str(sh, "name").unwrap_or("").to_string() };
        let name = xlsx_validate_sheet_name(&raw_name)?;
        if names.iter().any(|x| x.to_lowercase() == name.to_lowercase()) { return Err(format!("工作表名称重复：{}", name)); }
        let header = opt_bool(sh, "header", false); let xml = xlsx_sheet_xml(sh.get("rows"), sh.get("columns"), header, true)?; parse_xml(xml.as_bytes(), 400_000).map_err(|e| format!("生成 sheet 失败：{}", e))?;
        names.push(name); sheet_xmls.push(xml.into_bytes());
    }
    let mut parts: Vec<(String, Vec<u8>)> = vec![
        ("[Content_Types].xml".into(), xlsx_content_types(names.len()).into_bytes()),
        ("_rels/.rels".into(), xlsx_root_rels().into_bytes()),
        ("docProps/core.xml".into(), core_props_xml(&opt_str(args, "title").unwrap_or("").to_string()).into_bytes()),
        ("docProps/app.xml".into(), app_props_xml("Excel").into_bytes()),
        ("xl/workbook.xml".into(), xlsx_workbook_xml(&names).into_bytes()),
        ("xl/styles.xml".into(), xlsx_styles_xml().into_bytes()),
        ("xl/_rels/workbook.xml.rels".into(), xlsx_workbook_rels(names.len()).into_bytes()),
    ];
    for (i, b) in sheet_xmls.into_iter().enumerate() { parts.push((format!("xl/worksheets/sheet{}.xml", i + 1), b)); }
    let bytes = write_zip(&parts)?; validate_office_package(&bytes, OfficeKind::Xlsx)?; write_workspace_atomic(store, ws, &path, &bytes, overwrite)?;
    Ok(json!({"ok": true, "path": path, "format": "xlsx", "bytes": bytes.len(), "sheets": names}))
}

fn xlsx_rels_map(parts: &[(String, Vec<u8>)]) -> HashMap<String, String> {
    let mut map = HashMap::new();
    if let Some(root) = zip_get(parts, "xl/_rels/workbook.xml.rels").and_then(|b| parse_xml(b, 20_000).ok()) {
        for r in child_nodes(&root, "Relationship") { if let (Some(id), Some(t)) = (attrs_get(r, "Id"), attrs_get(r, "Target")) { let target = if let Some(rest) = t.strip_prefix('/') { rest.to_string() } else if t.starts_with("xl/") { t.to_string() } else { format!("xl/{}", t.trim_start_matches("./")) }; map.insert(id.to_string(), target); } }
    }
    map
}
fn xlsx_sheet_list(parts: &[(String, Vec<u8>)]) -> Result<Vec<Value>, String> {
    let wb = parse_part(parts, "xl/workbook.xml", 50_000)?; let rels = xlsx_rels_map(parts);
    let mut out = Vec::new();
    let sheet_nodes: Vec<&XNode> = child_nodes(&wb, "sheets").first().map(|s| child_nodes(s, "sheet")).unwrap_or_default();
    for (i, sh) in sheet_nodes.into_iter().enumerate() {
        let name = attrs_get(sh, "name").unwrap_or("").to_string(); let rid = attrs_get(sh, "id").or_else(|| attr_exact(sh, "r:id")).or_else(|| sh.attrs.iter().find(|(k, _)| local(k) == "id").map(|(_, v)| v.as_str())).unwrap_or("");
        let target = rels.get(rid).cloned().ok_or_else(|| format!("工作表 {} 的关系缺失", name))?;
        out.push(json!({"index": i + 1, "name": name, "target": target}));
    }
    if out.is_empty() { return Err("Excel 工作簿没有工作表".into()); }
    Ok(out)
}
fn xlsx_shared_strings(parts: &[(String, Vec<u8>)]) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(root) = zip_get(parts, "xl/sharedStrings.xml").and_then(|b| parse_xml(b, 500_000).ok()) {
        for si in child_nodes(&root, "si") { out.push(descendant_text(si)); }
    }
    out
}
fn xlsx_numfmts(parts: &[(String, Vec<u8>)]) -> HashMap<u32, String> {
    let mut map = HashMap::new();
    for (id, code) in [(0u32, "General"), (1, "0"), (2, "0.00"), (3, "#,##0"), (4, "#,##0.00"), (9, "0%"), (10, "0.00%"), (14, "yyyy-mm-dd"), (49, "@")] { map.insert(id, code.to_string()); }
    if let Some(root) = zip_get(parts, "xl/styles.xml").and_then(|b| parse_xml(b, 100_000).ok()) {
        for nf in child_nodes(&root, "numFmt") { if let (Some(id), Some(code)) = (attrs_get(nf, "numFmtId").and_then(|s| s.parse::<u32>().ok()), attrs_get(nf, "formatCode")) { map.insert(id, code.to_string()); } }
    }
    map
}
fn xlsx_styles_list(parts: &[(String, Vec<u8>)]) -> Vec<Value> {
    let fmts = xlsx_numfmts(parts); let mut out = Vec::new();
    if let Some(root) = zip_get(parts, "xl/styles.xml").and_then(|b| parse_xml(b, 100_000).ok()) {
        if let Some(xfs) = child_nodes(&root, "cellXfs").first() { for xf in child_nodes(xfs, "xf") { let id = attrs_get(xf, "numFmtId").and_then(|s| s.parse::<u32>().ok()).unwrap_or(0); out.push(json!(fmts.get(&id).cloned().unwrap_or_else(|| format!("numFmt:{}", id)))); } }
    }
    out
}
fn xlsx_collect_cells(root: &XNode, shared: &[String], styles: &[Value], offset: usize, limit: usize) -> (Vec<Value>, Option<(usize, usize)>, usize, usize, usize) {
    let mut rows_out: Vec<Value> = Vec::new(); let mut max_row = 0usize; let mut max_col = 0usize; let mut nonempty = 0usize; let mut last_returned = offset; let mut truncated_cols = false;
    let Some(data) = child_nodes(root, "sheetData").first().copied() else { return (rows_out, None, 0, 0, 0); };
    let limit = limit.max(1); let end_row = offset.saturating_add(limit);
    for (ri_fallback, row) in child_nodes(data, "row").into_iter().enumerate() {
        let rno = attrs_get(row, "r").and_then(|s| s.parse::<usize>().ok()).unwrap_or(ri_fallback + 1);
        let mut cells_out = Vec::new(); let mut ci_fallback = 0usize;
        for cell in child_nodes(row, "c") {
            ci_fallback += 1; let raw_ref = attrs_get(cell, "r").unwrap_or("").to_string(); let (cr, cc) = parse_cell_ref(&raw_ref).unwrap_or((rno, ci_fallback));
            let t = attrs_get(cell, "t").unwrap_or("n"); let style_idx = attrs_get(cell, "s").and_then(|s| s.parse::<usize>().ok());
            let f = child_nodes(cell, "f").first().map(|x| descendant_text(x)).filter(|s| !s.is_empty());
            let vtxt = child_nodes(cell, "v").first().map(|x| descendant_text(x)).unwrap_or_default();
            let is_txt: String = if t == "inlineStr" { child_nodes(cell, "is").first().map(|x| descendant_text(x)).unwrap_or_default() } else { String::new() };
            let (kind, value, cached) = if let Some(fm) = f {
                let cached_val = if !vtxt.is_empty() { Some(match t { "s" => shared.get(vtxt.trim().parse::<usize>().unwrap_or(usize::MAX)).cloned().unwrap_or_default(), "b" => (vtxt == "1").to_string(), "str" | "inlineStr" => if t == "inlineStr" { is_txt.clone() } else { vtxt.clone() }, _ => vtxt.clone() }) } else { None };
                ("formula".to_string(), Value::String(format!("={}", fm)), cached_val)
            } else { match t {
                "s" => { let s = vtxt.trim().parse::<usize>().ok().and_then(|i| shared.get(i)).cloned().unwrap_or_else(|| format!("(无效共享字符串 {})", vtxt)); ("string".to_string(), Value::String(s), None) }
                "inlineStr" => ("string".to_string(), Value::String(is_txt), None),
                "str" => ("string".to_string(), Value::String(vtxt), None),
                "b" => ("boolean".to_string(), Value::Bool(vtxt == "1" || vtxt.eq_ignore_ascii_case("true")), None),
                "e" => ("error".to_string(), Value::String(vtxt), None),
                _ => { if vtxt.trim().is_empty() { ("empty".to_string(), Value::Null, None) } else if let Ok(n) = vtxt.trim().parse::<f64>() { let nv = if n.fract() == 0.0 && n.abs() <= 9_007_199_254_740_992.0 { Value::Number(serde_json::Number::from(n as i64)) } else { serde_json::Number::from_f64(n).map(Value::Number).unwrap_or(Value::String(vtxt.clone())) }; ("number".to_string(), nv, None) } else { ("number".to_string(), Value::String(vtxt), None) } }
            } };
            if matches!(value, Value::Null) && cached.is_none() { continue; }
            nonempty += 1; max_row = max_row.max(cr); max_col = max_col.max(cc);
            if cr > offset && cr <= end_row {
                if cells_out.len() < 80 {
                    let mut cell_obj = Map::new(); cell_obj.insert("ref".into(), json!(format!("{}{}", col_letters(cc), cr))); cell_obj.insert("col".into(), json!(cc)); cell_obj.insert("type".into(), json!(kind));
                    let mut val_fmt = value; if let Value::String(s) = &val_fmt { if s.chars().count() > 600 { val_fmt = Value::String(s.chars().take(600).collect::<String>() + "…"); } }
                    cell_obj.insert("value".into(), val_fmt); if let Some(cv) = cached { cell_obj.insert("cached".into(), json!(cv)); }
                    if let Some(si) = style_idx { if let Some(nf) = styles.get(si) { cell_obj.insert("number_format".into(), nf.clone()); } }
                    cells_out.push(Value::Object(cell_obj));
                } else { truncated_cols = true; }
            }
        }
        if rno > offset && rno <= end_row && !cells_out.is_empty() { rows_out.push(json!({"row": rno, "cells": cells_out})); last_returned = rno; }
    }
    (rows_out, if max_row > 0 { Some((max_row, max_col)) } else { None }, last_returned, nonempty, if truncated_cols { 1 } else { 0 })
}
fn read_xlsx_data(parts: &[(String, Vec<u8>)], args: &Value) -> Result<Value, String> {
    let sheets = xlsx_sheet_list(parts)?;
    let sel = match args.get("sheet") {
        None | Some(Value::Null) => 0usize,
        Some(Value::Number(n)) => { let i = n.as_u64().ok_or("sheet 序号无效")? as usize; if i == 0 || i > sheets.len() { return Err(format!("工作表序号 {} 超出范围（1–{}）", i, sheets.len())); } i - 1 }
        Some(Value::String(s)) => { let st = s.trim(); if let Some(pos) = sheets.iter().position(|x| x["name"].as_str() == Some(st)) { pos } else if let Ok(i) = st.parse::<usize>() { if i >= 1 && i <= sheets.len() { i - 1 } else { return Err(format!("工作表 {} 不存在；可用：{}", st, sheets.iter().map(|x| x["name"].as_str().unwrap_or("")).collect::<Vec<_>>().join("、"))) } } else { return Err(format!("工作表 {} 不存在；可用：{}", st, sheets.iter().map(|x| x["name"].as_str().unwrap_or("")).collect::<Vec<_>>().join("、"))) } }
        _ => return Err("sheet 必须是工作表名称或 1 起始序号".into()),
    };
    let sheet = &sheets[sel]; let target = sheet["target"].as_str().unwrap_or("");
    let root = parse_part(parts, target, 600_000)?;
    let shared = xlsx_shared_strings(parts); let styles = xlsx_styles_list(parts);
    let offset = args.get("offset").and_then(|x| x.as_u64()).unwrap_or(0) as usize; let limit = args.get("limit").and_then(|x| x.as_u64()).unwrap_or(30).clamp(1, 200) as usize;
    let (rows_out, dims, last_returned, nonempty, truncated_cols) = xlsx_collect_cells(&root, &shared, &styles, offset, limit);
    if nonempty > MAX_XLSX_CELLS { return Err(format!("工作表非空单元格过多（{} 个，上限 {}）；请先在 Excel 中精简或拆分后再读", nonempty, MAX_XLSX_CELLS)); }
    if truncated_cols == 1 { }
    let row_limit = limit;
    // 控制整体返回大小：按字符预算回退行
    let mut kept = rows_out; while kept.len() > 1 { let s = serde_json::to_string(&kept).map(|x| x.len()).unwrap_or(0); if s > 6200 { kept.pop(); } else { break; } }
    let mut col_trunc = truncated_cols == 1; for r in &kept { if let Some(cs) = r["cells"].as_array() { if cs.len() >= 80 { col_trunc = true; } } }
    let max_row = dims.map(|d| d.0).unwrap_or(0); let max_col = dims.map(|d| d.1).unwrap_or(0);
    let last_row_no = kept.last().and_then(|r| r["row"].as_u64()).map(|x| x as usize).unwrap_or(offset);
    let next_offset = if last_row_no < max_row && last_row_no >= offset { Some(last_row_no) } else { None };
    let sheets_meta: Vec<Value> = sheets.iter().map(|s| json!({"index": s["index"], "name": s["name"]})).collect();
    Ok(json!({"format": "xlsx", "sheets": sheets_meta, "sheet": sheet["name"], "sheet_index": sel + 1, "range": if max_row > 0 { format!("A1:{}{}", col_letters(max_col), max_row) } else { "A1".to_string() }, "max_row": max_row, "max_col": max_col, "nonempty_cells": nonempty, "rows": kept, "offset": offset, "limit": row_limit, "next_offset": next_offset, "has_more": next_offset.is_some(), "cells_truncated_per_row": col_trunc, "note": "offset 为跳过的行数（0 起）；每行最多返回 80 个单元格；公式返回以 = 开头的文本，cached 为可选缓存值"}))
}

fn xlsx_find_sheet<'a>(sheets: &'a [Value], sel: &Value) -> Result<&'a Value, String> {
    match sel { Value::String(s) => { let st = s.trim(); if let Some(sh) = sheets.iter().find(|x| x["name"].as_str() == Some(st)) { Ok(sh) } else if let Ok(i) = st.parse::<usize>() { if i >= 1 && i <= sheets.len() { Ok(&sheets[i - 1]) } else { Err(format!("工作表 {} 不存在", st)) } } else { Err(format!("工作表 {} 不存在", st)) } }, Value::Number(n) => { let i = n.as_u64().unwrap_or(0) as usize; if i >= 1 && i <= sheets.len() { Ok(&sheets[i - 1]) } else { Err(format!("工作表序号 {} 超出范围", i)) } }, _ => Err("sheet 必须是名称或 1 起始序号".into()) }
}
fn xlsx_find_path(n: &XNode, want: &str, path: &mut Vec<usize>, out: &mut Option<Vec<usize>>) { if out.is_some() { return; } for (i, c) in n.children.iter().enumerate() { if let XChild::Node(x) = c { path.push(i); if local(&x.name) == want { *out = Some(path.clone()); } else { xlsx_find_path(x, want, path, out); } path.pop(); if out.is_some() { return; } } } }
fn xlsx_find_path_mut<'a>(root: &'a mut XNode, want: &str) -> Option<&'a mut XNode> { let mut p = None; { xlsx_find_path(root, want, &mut Vec::new(), &mut p); } p.and_then(|path| node_by_path_mut(root, &path)) }
fn xlsx_parse_fragment(xml: &str) -> Result<Vec<XChild>, String> { let wrapped = format!("<__qz xmlns=\"{}\">{}</__qz>", NS_SS, xml); let r = parse_xml(wrapped.as_bytes(), 100_000)?; Ok(r.children) }

fn xlsx_ensure_style_for_format(styles: &mut XNode, fmt: &str) -> Result<u32, String> {
    let target = fmt_style_id(fmt)?; if target == 1 { return Ok(1); } // 表头样式由调用方指定
    let fmts = [(1u32, "0"), (2, "0.00"), (4, "#,##0.00"), (9, "0%"), (10, "0.00%"), (14, "yyyy-mm-dd"), (49, "@")];
    let lower = fmt.trim().to_lowercase();
    let (numfmt_id, code) = match lower.as_str() { "integer" | "int" => (1u32, "0"), "number" => (2u32, "0.00"), "comma" => (4u32, "#,##0.00"), "percent" => (10u32, "0.00%"), "percent0" => (9u32, "0%"), "date" => (14u32, "yyyy-mm-dd"), "text" => (49u32, "@"), "general" | "" => return Ok(0), _ => return Err("number_format 只支持 general/integer/number/comma/percent/percent0/date/text".into()) };
    let _ = fmts;
    let path = { let mut p = None; xlsx_find_path(styles, "cellXfs", &mut Vec::new(), &mut p); p };
    let xfs_path = path.ok_or("styles.xml 缺少 cellXfs")?;
    let existing: Vec<(u32, usize)> = { let xfs = node_by_path_mut(styles, &xfs_path).unwrap(); let mut n = xfs.children.iter().filter(|c| matches!(c, XChild::Node(x) if local(&x.name)=="xf")).count(); n = n.max(1); let _ = n; let mut idx = 0usize; let mut v = Vec::new(); for xf in child_nodes(xfs, "xf") { let id = attrs_get(xf, "numFmtId").and_then(|s| s.parse::<u32>().ok()).unwrap_or(0); let has_align = !child_nodes(xf, "alignment").is_empty(); let fill = attrs_get(xf, "fillId").unwrap_or("0"); v.push((id, idx)); let _ = (has_align, fill); idx += 1; } v };
    // 复用与格式一致的普通样式（fontId=0 fillId=0 borderId=0 且 numFmtId 匹配）；优先固定表里已知索引
    for (id, idx) in &existing { if *id == numfmt_id && *idx >= 2 && *idx <= 8 { return Ok(*idx as u32); } }
    let new_id = existing.len() as u32;
    if !code.is_empty() {
        let xfs = node_by_path_mut(styles, &xfs_path).unwrap();
        let newxf = xlsx_parse_fragment(&format!("<xf numFmtId=\"{}\" fontId=\"0\" fillId=\"0\" borderId=\"0\" xfId=\"0\" applyNumberFormat=\"1\"/>", numfmt_id))?.into_iter().find_map(|c| if let XChild::Node(n) = c { Some(n) } else { None }).ok_or("构建样式失败")?;
        xfs.children.push(XChild::Node(newxf)); if let Some(cnt) = xfs.attrs.iter_mut().find(|(k, _)| k == "count") { cnt.1 = (existing.len() + 1).to_string(); }
    }
    Ok(new_id)
}
fn xlsx_edit(store: &Store, ws: &str, path: &str, ops: &[Value]) -> Result<Value, String> {
    let target = store.resolve_ws_in(ws, path)?; let bytes = fs::read(&target).map_err(|e| format!("读取工作簿失败：{}", e))?; if bytes.len() > OFFICE_MAX_BYTES { return Err("工作簿超过 20MB 上限".into()); }
    validate_office_package(&bytes, OfficeKind::Xlsx)?;
    let mut parts = read_zip(&bytes, OFFICE_MAX_UNZIP, OFFICE_MAX_ENTRIES)?;
    let mut wb = parse_part(&parts, "xl/workbook.xml", 100_000)?; ensure_ns(&mut wb, "r", NS_R);
    let mut rels_dom = parse_part(&parts, "xl/_rels/workbook.xml.rels", 50_000)?;
    // styles
    if zip_get(&parts, "xl/styles.xml").is_none() { parts.push(("xl/styles.xml".into(), xlsx_styles_xml().into_bytes())); }
    let mut styles = parse_part(&parts, "xl/styles.xml", 150_000)?;
    let mut sheets = xlsx_sheet_list(&parts)?; let mut applied = Vec::new(); let mut changed_parts: HashMap<String, XNode> = HashMap::new();
    // 记录 workbook rel 当前最大 rId 和已有 sheet 文件编号
    let mut max_rid = 0usize; for r in child_nodes(&rels_dom, "Relationship") { if let Some(id) = attrs_get(r, "Id") { if let Some(n) = id.strip_prefix("rId").and_then(|x| x.parse::<usize>().ok()) { max_rid = max_rid.max(n); } } }
    let mut next_sheet_no = 1usize; while parts.iter().any(|(n, _)| n == &format!("xl/worksheets/sheet{}.xml", next_sheet_no)) { next_sheet_no += 1; }
    let mut next_rid = max_rid + 1;
    for (oi, op) in ops.iter().enumerate() {
        let o = op.get("op").and_then(|x| x.as_str()).ok_or_else(|| format!("ops[{}].op 缺失", oi))?;
        if o == "add_sheet" {
            let raw_name = req_str(op, "name")?; let name = xlsx_validate_sheet_name(raw_name)?;
            if sheets.iter().any(|s| s["name"].as_str().unwrap_or("").to_lowercase() == name.to_lowercase()) { return Err(format!("工作表已存在：{}", name)); }
            if sheets.len() >= MAX_XLSX_SHEETS { return Err("工作表数量超过上限".into()); }
            let header = opt_bool(op, "header", false); let xml = xlsx_sheet_xml(op.get("rows"), op.get("columns"), header, true)?; parse_xml(xml.as_bytes(), 400_000).map_err(|e| format!("add_sheet 生成失败：{}", e))?;
            let sheet_name = format!("xl/worksheets/sheet{}.xml", next_sheet_no); next_sheet_no += 1; parts.push((sheet_name.clone(), xml.into_bytes()));
            let rid = format!("rId{}", next_rid); next_rid += 1;
            // workbook sheet entry
            let existing_sheets: Vec<&XNode> = child_nodes(&wb, "sheets").first().map(|s| child_nodes(s, "sheet")).unwrap_or_default();
            let max_sheet_id = existing_sheets.iter().filter_map(|s| attrs_get(s, "sheetId").and_then(|x| x.parse::<u32>().ok())).max().unwrap_or(0);
            let frag = xlsx_parse_fragment(&format!("<sheet name=\"{}\" sheetId=\"{}\" r:id=\"{}\"/>", xml_escape_attr(&name), max_sheet_id + 1, rid))?;
            // 插入到 sheets 子节点末尾
            fn insert_into<'a>(n: &'a mut XNode, want: &str, child: XChild) -> bool { if local(&n.name) == want { n.children.push(child); return true; } for c in &mut n.children { if let XChild::Node(x) = c { if insert_into(x, want, child.clone()) { return true; } } } false }
            if !insert_into(&mut wb, "sheets", frag.into_iter().next().ok_or("构建 sheet 条目失败")?) { return Err("workbook 缺少 sheets".into()); }
            let rel_frag = xlsx_parse_fragment(&format!("<Relationship Id=\"{}\" Type=\"{}/worksheet\" Target=\"worksheets/{}\"/>", rid, OFFICE_REL, sheet_name.rsplit('/').next().unwrap_or("")))?;
            if let Some(rc) = rel_frag.into_iter().next() { rels_dom.children.push(rc); }
            let _ = max_sheet_id;
            // content types
            let mut ct = zip_get(&parts, "[Content_Types].xml").map(|b| String::from_utf8_lossy(b).into_owned()).unwrap_or_default();
            if !ct.contains(&format!("/{}", sheet_name)) { if let Some(i) = ct.rfind("</Types>") { ct.insert_str(i, &format!("<Override PartName=\"/{}\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml\"/>", sheet_name)); } }
            zip_set(&mut parts, "[Content_Types].xml", ct.into_bytes());
            sheets = xlsx_sheet_list(&parts)?; xml_ok(&wb, "workbook")?; applied.push(json!({"op": o, "name": name})); continue;
        }
        if o == "append_rows" {
            let sel = op.get("sheet").ok_or_else(|| format!("ops[{}].sheet 缺失", oi))?; let sh = xlsx_find_sheet(&sheets, sel)?.clone(); let target_part = sh["target"].as_str().unwrap_or("").to_string();
            let mut dom = if let Some(d) = changed_parts.remove(&target_part) { d } else { parse_part(&parts, &target_part, 600_000)? };
            let rows = op.get("rows").and_then(|x| x.as_array()).ok_or("append_rows.rows 必须是数组")?; if rows.is_empty() { return Err("append_rows.rows 不能为空".into()); }
            let max_row = { let mut mr = 0usize; if let Some(data) = child_nodes(&dom, "sheetData").first() { for r in child_nodes(data, "row") { mr = mr.max(attrs_get(r, "r").and_then(|x| x.parse::<usize>().ok()).unwrap_or(mr + 1)); } } mr };
            if max_row + rows.len() > MAX_XLSX_ROWS { return Err(format!("追加后超过行数上限 {}", MAX_XLSX_ROWS)); }
            let data = xlsx_find_path_mut(&mut dom, "sheetData").ok_or("工作表缺少 sheetData")?;
            let header = opt_bool(op, "header", false); let mut added = 0;
            for (ri, row) in rows.iter().enumerate() { let rno = max_row + 1 + ri; let xml = xlsx_row_xml(rno, row, header && ri == 0, 0)?; if xml.is_empty() { continue; } let frag = xlsx_parse_fragment(&xml)?; for c in frag { data.children.push(c); } added += 1; }
            changed_parts.insert(target_part, dom); applied.push(json!({"op": o, "sheet": sh["name"], "added_rows": added})); continue;
        }
        if o == "set_cell" || o == "set_formula" {
            let sel = op.get("sheet").ok_or_else(|| format!("ops[{}].sheet 缺失", oi))?; let sh = xlsx_find_sheet(&sheets, sel)?.clone(); let target_part = sh["target"].as_str().unwrap_or("").to_string();
            let mut dom = if let Some(d) = changed_parts.remove(&target_part) { d } else { parse_part(&parts, &target_part, 600_000)? };
            let cellref = req_str(op, "cell")?; let (rno, cno) = parse_cell_ref(cellref)?; let ref_norm = format!("{}{}", col_letters(cno), rno);
            let nf = opt_str(op, "number_format").map(|s| s.to_string());
            let style_for_nf: Option<u32> = if let Some(f) = &nf { Some(xlsx_ensure_style_for_format(&mut styles, f)?) } else { None };
            let spec = if o == "set_formula" { json!({"formula": req_str(op, "formula")?, "number_format": nf}) } else { let mut m = Map::new(); if let Some(v) = op.get("value") { m.insert("value".into(), v.clone()); } else { return Err(format!("ops[{}].value 缺失", oi)); } if let Some(f) = op.get("formula") { m.insert("formula".into(), f.clone()); } if let Some(n) = nf { m.insert("number_format".into(), Value::String(n)); } Value::Object(m) };
            // 若现有 cell 有 s 属性且未指定 number_format 保留之；简洁处理：显式 nf 用新样式，否则沿用旧 s（若非0）
            let existing_style: Option<u32> = xlsx_find_cell_style(&dom, &ref_norm);
            let effective_style = if style_for_nf.is_some() { style_for_nf } else { existing_style };
            let cx = xlsx_cell_xml(&ref_norm, &spec, effective_style, 0)?; if cx.is_empty() { return Err("单元格值为空，未写入（可写空字符串）".into()); }
            xlsx_upsert_cell(&mut dom, rno, cno, &cx)?;
            changed_parts.insert(target_part, dom); applied.push(json!({"op": o, "sheet": sh["name"], "cell": ref_norm})); continue;
        }
        if o == "set_column_width" {
            let sel = op.get("sheet").ok_or_else(|| format!("ops[{}].sheet 缺失", oi))?; let sh = xlsx_find_sheet(&sheets, sel)?.clone(); let target_part = sh["target"].as_str().unwrap_or("").to_string();
            let mut dom = if let Some(d) = changed_parts.remove(&target_part) { d } else { parse_part(&parts, &target_part, 600_000)? };
            let colsel = match op.get("column") { Some(Value::Number(n)) => n.as_u64().ok_or("column 无效")? as usize, Some(Value::String(s)) => col_number(s)?, _ => return Err("set_column_width.column 必须是列字母或 1 起始列号".into()) };
            let width = op.get("width").and_then(|x| x.as_f64()).ok_or("set_column_width.width 必须是数字")?; if !(1.0..=255.0).contains(&width) || colsel == 0 || colsel > MAX_XLSX_COLS { return Err("列宽需 1–255，列号 1–100".into()); }
            let cols_xml = format!("<cols><col min=\"{}\" max=\"{}\" width=\"{}\" customWidth=\"1\"/></cols>", colsel, colsel, width);
            // 移除可能冲突的现有 col 声明（重叠）再追加
            let mut rows_found = 0; fn strip_cols(n: &mut XNode, col: usize, rows_found: &mut usize) -> bool {
                if local(&n.name) == "cols" {
                    n.children.retain(|c| {
                        if let XChild::Node(x) = c {
                            if local(&x.name) == "col" {
                                let mn = attrs_get(x, "min").and_then(|s| s.parse::<usize>().ok()).unwrap_or(0);
                                let mx = attrs_get(x, "max").and_then(|s| s.parse::<usize>().ok()).unwrap_or(0);
                                if mn <= col && col <= mx { *rows_found += 1; return false; }
                            }
                        }
                        true
                    });
                    return true;
                }
                for c in &mut n.children { if let XChild::Node(x) = c { if strip_cols(x, col, rows_found) { return true; } } }
                false
            }
            strip_cols(&mut dom, colsel, &mut rows_found);
            let colfrag = xlsx_parse_fragment(&format!("<col min=\"{}\" max=\"{}\" width=\"{}\" customWidth=\"1\"/>", colsel, colsel, width))?.into_iter().find_map(|c| if let XChild::Node(n) = c { Some(n) } else { None }).ok_or("构建 col 失败")?;
            if let Some(existing) = xlsx_find_path_mut(&mut dom, "cols") { existing.children.push(XChild::Node(colfrag)); } else { let colsnode = xlsx_parse_fragment(&cols_xml)?.into_iter().find_map(|c| if let XChild::Node(n) = c { Some(n) } else { None }).ok_or("构建 cols 失败")?; let pos = dom.children.iter().position(|c| matches!(c, XChild::Node(x) if local(&x.name)=="sheetData")).unwrap_or(dom.children.len()); dom.children.insert(pos, XChild::Node(colsnode)); }
            changed_parts.insert(target_part, dom); applied.push(json!({"op": o, "sheet": sh["name"], "column": colsel, "width": width})); continue;
        }
        return Err(format!("ops[{}].op 不支持：{}（xlsx 支持 set_cell/set_formula/append_rows/add_sheet/set_column_width）", oi, o));
    }
    if changed_parts.is_empty() && applied.is_empty() { return Err("office_edit 没有任何操作".into()); }
    for (name, dom) in changed_parts { xml_ok(&dom, &name)?; zip_set(&mut parts, &name, serialize_xml(&dom).into_bytes()); }
    // 保存 workbook/rels/styles（工作簿变更或样式变更）
    if !sheets.is_empty() { let _ = &sheets; }
    xml_ok(&wb, "workbook")?; zip_set(&mut parts, "xl/workbook.xml", serialize_xml(&wb).into_bytes());
    xml_ok(&rels_dom, "workbook.xml.rels")?; zip_set(&mut parts, "xl/_rels/workbook.xml.rels", serialize_xml(&rels_dom).into_bytes());
    xml_ok(&styles, "styles.xml")?; zip_set(&mut parts, "xl/styles.xml", serialize_xml(&styles).into_bytes());
    let new_bytes = write_zip(&parts)?; validate_office_package(&new_bytes, OfficeKind::Xlsx)?; write_workspace_atomic(store, ws, path, &new_bytes, true)?;
    Ok(json!({"ok": true, "path": path, "format": "xlsx", "ops": applied, "bytes": new_bytes.len()}))
}
fn xml_ok(n: &XNode, what: &str) -> Result<(), String> { parse_xml(serialize_xml(n).as_bytes(), 1_000_000).map(|_| ()).map_err(|e| format!("生成的 {} 无效：{}", what, e)) }
fn xlsx_find_cell_style(dom: &XNode, cell_ref: &str) -> Option<u32> {
    fn walk(n: &XNode, r: &str) -> Option<u32> { for c in &n.children { if let XChild::Node(x) = c { if local(&x.name) == "c" && attrs_get(x, "r") == Some(r) { return attrs_get(x, "s").and_then(|s| s.parse::<u32>().ok()); } if let Some(v) = walk(x, r) { return Some(v); } } } None } walk(dom, cell_ref)
}
fn xlsx_upsert_cell(dom: &mut XNode, rno: usize, cno: usize, cell_xml: &str) -> Result<(), String> {
    let data = xlsx_find_path_mut(dom, "sheetData").ok_or("工作表缺少 sheetData")?;
    let mut row_idx = None; let mut rcount = 0usize; let mut row_fallback = 0usize;
    for (i, c) in data.children.iter().enumerate() { if let XChild::Node(x) = c { if local(&x.name) == "row" { rcount += 1; let rr = attrs_get(x, "r").and_then(|s| s.parse::<usize>().ok()).unwrap_or(rcount); let _ = row_fallback; row_fallback = rr; if rr == rno { row_idx = Some(i); break; } } } }
    let row_pos = if let Some(pos) = row_idx { pos } else {
        // 按 row 升序插入新行
        let mut insert_at = data.children.len(); let mut count = 0usize;
        for (i, c) in data.children.iter().enumerate() { if let XChild::Node(x) = c { if local(&x.name) == "row" { count += 1; let rr = attrs_get(x, "r").and_then(|s| s.parse::<usize>().ok()).unwrap_or(count); if rr > rno { insert_at = i; break; } } } }
        let emptyrow = xlsx_parse_fragment(&format!("<row r=\"{}\"/>", rno))?.into_iter().find_map(|c| if let XChild::Node(n) = c { Some(n) } else { None }).ok_or("构建 row 失败")?;
        data.children.insert(insert_at, XChild::Node(emptyrow)); insert_at
    };
    let row = match &mut data.children[row_pos] { XChild::Node(n) => n, _ => return Err("row 路径失效".into()) };
    if !row.attrs.iter().any(|(k, _)| k == "r") { row.attrs.push(("r".into(), rno.to_string())); }
    let newcell = xlsx_parse_fragment(cell_xml)?.into_iter().find_map(|c| if let XChild::Node(n) = c { Some(n) } else { None }).ok_or("构建 cell 失败")?;
    let mut insert_cell_at = None; let mut count = 0usize;
    for (i, c) in row.children.iter().enumerate() { if let XChild::Node(x) = c { if local(&x.name) == "c" { count += 1; let rr = attrs_get(x, "r").and_then(|s| parse_cell_ref(s).ok()).map(|p| p.1).unwrap_or(count); if rr == cno { // 替换: 保留原 s 的已在外部处理
            let mut nc = newcell; let _ = &mut nc; row.children[i] = XChild::Node(nc); return Ok(()); } if rr > cno { insert_cell_at = Some(i); break; } } } }
    let at = insert_cell_at.unwrap_or(row.children.len()); row.children.insert(at, XChild::Node(newcell)); Ok(())
}

// ================= PPTX =================
const NS_P: &str = "http://schemas.openxmlformats.org/presentationml/2006/main";
const SLIDE_W_EMU: i64 = 12192000; // 13.333in
const SLIDE_H_EMU: i64 = 6858000;  // 7.5in
const EMU_PER_IN: f64 = 914400.0;
const MAX_PPTX_SLIDES: usize = 50;
const MAX_SLIDE_SHAPES: usize = 120;

fn resolve_rel_target(base_part: &str, target: &str) -> String {
    let t = target.trim();
    if let Some(rest) = t.strip_prefix('/') { return rest.to_string(); }
    let mut segs: Vec<&str> = base_part.split('/').collect(); segs.pop();
    for part in t.split('/') { match part { "" | "." => {}, ".." => { segs.pop(); }, x => segs.push(x) } }
    segs.join("/")
}
fn pptx_rels_path(part: &str) -> String { match part.rfind('/') { Some(i) => format!("{}/_rels/{}.rels", &part[..i], &part[i + 1..]), None => format!("_rels/{}.rels", part) } }
fn pptx_part_rels(parts: &[(String, Vec<u8>)], part: &str) -> HashMap<String, String> {
    let mut map = HashMap::new(); let rp = pptx_rels_path(part);
    if let Some(root) = zip_get(parts, &rp).and_then(|b| parse_xml(b, 30_000).ok()) {
        for r in child_nodes(&root, "Relationship") { if let (Some(id), Some(t)) = (attrs_get(r, "Id"), attrs_get(r, "Target")) { map.insert(id.to_string(), resolve_rel_target(part, t)); } }
    }
    map
}
fn pptx_bool_attr(v: bool) -> &'static str { if v { "1" } else { "0" } }
fn pptx_hex_arg(v: &Value, key: &str) -> Result<Option<String>, String> { validate_color(v, key) }
fn pptx_in(v: &Value, key: &str, default: f64) -> f64 { v.get(key).and_then(|x| x.as_f64()).or_else(|| v.get(key).and_then(|x| x.as_i64()).map(|n| n as f64)).unwrap_or(default) }
fn pptx_opt_in(v: &Value, key: &str) -> Option<f64> { v.get(key).and_then(|x| x.as_f64()).or_else(|| v.get(key).and_then(|x| x.as_i64()).map(|n| n as f64)) }
fn inches_to_emu(v: f64) -> Result<i64, String> { if !v.is_finite() || v < 0.0 || v > 60.0 { return Err("位置/尺寸（英寸）超出范围（0–60）".into()); } Ok((v * EMU_PER_IN).round() as i64) }
fn pptx_slide_check_count(n: usize) -> Result<(), String> { if n == 0 || n > MAX_PPTX_SLIDES { Err(format!("幻灯片数量需为 1–{}", MAX_PPTX_SLIDES)) } else { Ok(()) } }

#[derive(Clone)]
struct PptxPara { text: String, level: u32, bullet: bool, ordered: bool, size_pt: u32, color: String, bold: bool, italic: bool, align: String }
fn pptx_parse_paragraphs(spec: &Value, default_size: u32, default_color: &str, default_bullet: bool, ordered: bool, forced_color: Option<&str>, forced_bold: bool) -> Result<Vec<PptxPara>, String> {
    let mut out: Vec<PptxPara> = Vec::new();
    fn add_lines(out: &mut Vec<PptxPara>, text: &str, level: u32, bullet: bool, ordered: bool, size: u32, color: &str, bold: bool, italic: bool, align: &str) -> Result<(), String> {
        let raw = bounded_text(text, "幻灯片文字", MAX_TEXT_CHARS)?;
        for line in raw.split('\n') { if out.len() >= 1000 { return Err("幻灯片文字段落过多".into()); } out.push(PptxPara { text: line.to_string(), level, bullet, ordered, size_pt: size, color: color.to_string(), bold, italic, align: align.to_string() }); }
        Ok(())
    }
    match spec {
        Value::String(s) => { add_lines(&mut out, s, 0, default_bullet, ordered, default_size, forced_color.unwrap_or(default_color), forced_bold, false, "l")?; }
        Value::Array(arr) => {
            if arr.len() > 500 { return Err("幻灯片段落过多（最多 500）".into()); }
            for it in arr {
                if let Some(s) = it.as_str() { add_lines(&mut out, s, 0, default_bullet, ordered, default_size, forced_color.unwrap_or(default_color), forced_bold, false, "l")?; continue; }
                let o = it.as_object().ok_or("段落必须是字符串或对象")?;
                let raw = o.get("text").and_then(|x| x.as_str()).unwrap_or("");
                let level = o.get("level").and_then(|x| x.as_u64()).unwrap_or(0); if level > 4 { return Err("段落 level 需为 0–4".into()); }
                let bullet = o.get("bullets").and_then(|x| x.as_bool()).or_else(|| o.get("bullet").and_then(|x| x.as_bool())).unwrap_or(default_bullet);
                let ord = o.get("ordered").and_then(|x| x.as_bool()).unwrap_or(ordered);
                let size = o.get("font_size").or_else(|| o.get("font_size_pt")).and_then(|x| x.as_u64()).unwrap_or(default_size as u64); if !(6..=96).contains(&size) { return Err("font_size 需在 6–96 pt".into()); }
                let color = if let Some(x) = o.get("color") { let hx = x.as_str().ok_or("color 必须是 6 位十六进制")?.trim().trim_start_matches('#'); if hx.len() != 6 || !hx.chars().all(|c| c.is_ascii_hexdigit()) { return Err("color 必须是 6 位十六进制".into()); } hx.to_uppercase() } else { forced_color.unwrap_or(default_color).to_string() };
                let bold = o.get("bold").and_then(|x| x.as_bool()).unwrap_or(forced_bold); let italic = o.get("italic").and_then(|x| x.as_bool()).unwrap_or(false);
                let align = match o.get("align").and_then(|x| x.as_str()).unwrap_or("left").to_lowercase().as_str() { "left" | "l" => "l", "center" | "ctr" => "ctr", "right" | "r" => "r", "justify" => "just", _ => return Err("align 只能是 left/center/right/justify".into()) };
                add_lines(&mut out, raw, level as u32, bullet, ord, size as u32, &color, bold, italic, align)?;
            }
        }
        _ => return Err("text 必须是字符串或段落数组".into()),
    }
    Ok(out)
}
fn pptx_para_xml(p: &PptxPara, in_table: bool) -> String {
    let mut s = String::from("<a:p>");
    let sz = p.size_pt * 100; let color = &p.color;
    if in_table { s.push_str("<a:pPr algn=\"l\"/>"); } else {
        let mar = 342900u32.saturating_mul(p.level + 1); let indent = if p.bullet { 285750 } else { 0 };
        s.push_str(&format!("<a:pPr algn=\"{}\" marL=\"{}\" indent=\"-{}\">", p.align, if p.bullet { mar } else { 0 }, indent));
        if p.bullet { if p.ordered { s.push_str("<a:buFont typeface=\"Arial\"/><a:buAutoNum type=\"arabicPeriod\"/>"); } else { s.push_str("<a:buFont typeface=\"Arial\"/><a:buChar char=\"•\"/>"); } } else { s.push_str("<a:buNone/>"); }
        s.push_str("</a:pPr>");
    }
    let text = if in_table { xml_text(&p.text) } else { xml_text(&p.text) };
    s.push_str(&format!("<a:r><a:rPr lang=\"zh-CN\" altLang=\"en-US\" sz=\"{}\" b=\"{}\" i=\"{}\"{}><a:solidFill><a:srgbClr val=\"{}\"/></a:solidFill><a:latin typeface=\"Calibri\"/><a:ea typeface=\"Microsoft YaHei\"/></a:rPr><a:t>{}</a:t></a:r>", sz, pptx_bool_attr(p.bold), pptx_bool_attr(p.italic), if !in_table && p.bullet { "" } else { "" }, color, text));
    s.push_str(&format!("<a:endParaRPr lang=\"zh-CN\" sz=\"{}\"/></a:p>", sz)); s
}
fn pptx_shape_skeleton() -> &'static str {
    "<p:nvGrpSpPr><p:cNvPr id=\"1\" name=\"\"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr><a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"0\" cy=\"0\"/><a:chOff x=\"0\" y=\"0\"/><a:chExt cx=\"0\" cy=\"0\"/></a:xfrm></p:grpSpPr>"
}
fn pptx_textbox_xml(id: u32, name: &str, x: i64, y: i64, cx: i64, cy: i64, paras: &[PptxPara]) -> String {
    let mut s = format!("<p:sp><p:nvSpPr><p:cNvPr id=\"{}\" name=\"{}\"/><p:cNvSpPr txBox=\"1\"/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x=\"{}\" y=\"{}\"/><a:ext cx=\"{}\" cy=\"{}\"/></a:xfrm><a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom><a:noFill/><a:ln><a:noFill/></a:ln></p:spPr><p:txBody><a:bodyPr wrap=\"square\" lIns=\"45720\" tIns=\"45720\" rIns=\"45720\" bIns=\"45720\"/><a:lstStyle/>", id, xml_escape_attr(name), x, y, cx, cy);
    for p in paras { s.push_str(&pptx_para_xml(p, false)); }
    s.push_str("<a:endParaRPr lang=\"zh-CN\"/></p:txBody></p:sp>"); s
}
fn pptx_table_xml(id: u32, name: &str, x: i64, y: i64, cx: i64, cy: i64, table: &Value) -> Result<String, String> {
    let rows = table.get("rows").and_then(|v| v.as_array()).ok_or("table.rows 必须是行的数组")?;
    if rows.is_empty() { return Err("table.rows 不能为空".into()); } if rows.len() > 100 { return Err("表格最多 100 行".into()); }
    let header = opt_bool(table, "header", false); let mut data: Vec<Vec<String>> = Vec::new(); let mut ncols = 0usize;
    for r in rows { let arr = r.as_array().ok_or("table.rows 每行必须是数组")?; if arr.len() > 30 { return Err("表格最多 30 列".into()); } ncols = ncols.max(arr.len()); let mut rr = Vec::new(); for c in arr { rr.push(scalar_text(c)?); } data.push(rr); }
    if ncols == 0 { return Err("表格至少 1 列".into()); }
    let mut col_w: Vec<i64> = vec![cx / ncols as i64; ncols];
    if let Some(arr) = table.get("col_widths").and_then(|v| v.as_array()) { if arr.len() != ncols { return Err("col_widths 数量必须等于列数".into()); } let mut sum = 0i64; for (i, x) in arr.iter().enumerate() { let w = inches_to_emu(x.as_f64().ok_or("col_widths 单位是英寸")?)?; if w < 100000 { return Err("列宽过小".into()); } col_w[i] = w; sum += w; } if sum > SLIDE_W_EMU { return Err("表格列宽总和超出幻灯片宽度".into()); } }
    let rh = (cy / data.len() as i64).max(200000);
    let mut s = format!("<p:graphicFrame><p:nvGraphicFramePr><p:cNvPr id=\"{}\" name=\"{}\"/><p:cNvGraphicFramePr><a:graphicFrameLocks noGrp=\"1\"/></p:cNvGraphicFramePr><p:nvPr/></p:nvGraphicFramePr><p:xfrm><a:off x=\"{}\" y=\"{}\"/><a:ext cx=\"{}\" cy=\"{}\"/></p:xfrm><a:graphic><a:graphicData uri=\"http://schemas.openxmlformats.org/drawingml/2006/table\"><a:tbl><a:tblPr firstRow=\"{}\" bandRow=\"1\"/><a:tblGrid>", id, xml_escape_attr(name), x, y, cx, cy, if header { "1" } else { "0" });
    for w in &col_w { s.push_str(&format!("<a:gridCol w=\"{}\"/>", w)); } s.push_str("</a:tblGrid>");
    for (ri, row) in data.iter().enumerate() {
        s.push_str(&format!("<a:tr h=\"{}\">", rh));
        for ci in 0..ncols {
            let txt = row.get(ci).map(|s| s.as_str()).unwrap_or(""); let is_h = header && ri == 0;
            let p = PptxPara { text: txt.to_string(), level: 0, bullet: false, ordered: false, size_pt: if is_h { 15 } else { 13 }, color: if is_h { "1F3864".into() } else { "222222".into() }, bold: is_h, italic: false, align: "l".into() };
            s.push_str(&format!("<a:tc><a:txBody><a:bodyPr/><a:lstStyle/>{}</a:txBody><a:tcPr marL=\"72000\" marR=\"72000\" marT=\"36000\" marB=\"36000\" anchor=\"ctr\"><a:solidFill><a:srgbClr val=\"{}\"/></a:solidFill><a:lnL w=\"6350\"><a:solidFill><a:srgbClr val=\"B0B8C4\"/></a:solidFill></a:lnL><a:lnR w=\"6350\"><a:solidFill><a:srgbClr val=\"B0B8C4\"/></a:solidFill></a:lnR><a:lnT w=\"6350\"><a:solidFill><a:srgbClr val=\"B0B8C4\"/></a:solidFill></a:lnT><a:lnB w=\"6350\"><a:solidFill><a:srgbClr val=\"B0B8C4\"/></a:solidFill></a:lnB></a:tcPr></a:tc>", pptx_para_xml(&p, true), if is_h { "D9E2F3" } else { "FFFFFF" }));
        }
        s.push_str("</a:tr>");
    }
    s.push_str("</a:tbl></a:graphicData></a:graphic></p:graphicFrame>"); Ok(s)
}

struct PptxMedia { next_rid: usize, next_media: usize, rels: Vec<(String, String, String)>, media: Vec<(String, Vec<u8>)> }
impl PptxMedia {
    fn add_image(&mut self, store: &Store, ws: &str, iid: u32, pic: &Value, existing_rid: Option<usize>) -> Result<String, String> {
        let p = req_str(pic, "path")?.to_string(); let img = load_office_image(store, ws, &p)?;
        let rid = format!("rId{}", existing_rid.unwrap_or_else(|| { let r = self.next_rid.max(2); self.next_rid = r + 1; r }));
        let media_name = format!("image{}.{}", { let n = self.next_media.max(1); self.next_media = n + 1; n }, if img.ext == "png" { "png" } else { "jpeg" });
        let target = format!("media/{}", media_name); // relative to ppt/slides/../media? slide rels target ../media/imageN.png
        self.rels.push((rid.clone(), format!("{}/image", NS_R), format!("../media/{}", media_name)));
        self.media.push((format!("ppt/media/{}", media_name), img.bytes));
        let wpx = img.w as f64; let hpx = img.h as f64;
        let (mut w, mut h) = (match pptx_opt_in(pic, "width") { Some(v) => v, None => match pptx_opt_in(pic, "height") { Some(hh) => hh * wpx / hpx, None => (wpx / 96.0).min(8.0) } }, match pptx_opt_in(pic, "height") { Some(v) => v, None => match pptx_opt_in(pic, "width") { Some(ww) => ww * hpx / wpx, None => (hpx / 96.0).min(5.2) } });
        if pptx_opt_in(pic, "width").is_some() && pptx_opt_in(pic, "height").is_none() { h = w * hpx / wpx; }
        if pptx_opt_in(pic, "height").is_some() && pptx_opt_in(pic, "width").is_none() { w = h * wpx / hpx; }
        if !(0.1..=20.0).contains(&w) || !(0.1..=20.0).contains(&h) { return Err("图片显示尺寸需在 0.1–20 英寸之间".into()); }
        let x = pptx_opt_in(pic, "x").unwrap_or(((SLIDE_W_EMU as f64 / EMU_PER_IN) - w) / 2.0); let y = pptx_opt_in(pic, "y").unwrap_or(1.35);
        let cx = inches_to_emu(w)?; let cy = inches_to_emu(h)?; let ex = inches_to_emu(x)?; let ey = inches_to_emu(y)?;
        if ex + cx > SLIDE_W_EMU + 9144 || ey + cy > SLIDE_H_EMU + 9144 { return Err("图片超出幻灯片边界，请调整 x/y/width/height（英寸）".into()); }
        let _ = target;
        Ok(format!("<p:pic><p:nvPicPr><p:cNvPr id=\"{}\" name=\"Image {}\"/><p:cNvPicPr><a:picLocks noChangeAspect=\"1\"/></p:cNvPicPr><p:nvPr/></p:nvPicPr><p:blipFill><a:blip r:embed=\"{}\"/><a:stretch><a:fillRect/></a:stretch></p:blipFill><p:spPr><a:xfrm><a:off x=\"{}\" y=\"{}\"/><a:ext cx=\"{}\" cy=\"{}\"/></a:xfrm><a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom></p:spPr></p:pic>", iid, iid, rid, ex, ey, cx, cy))
    }
}
fn pptx_validate_hex(v: Option<&str>) -> Result<Option<String>, String> { match v { None => Ok(None), Some(s) => { let hx = s.trim().trim_start_matches('#'); if hx.len() != 6 || !hx.chars().all(|c| c.is_ascii_hexdigit()) { Err("颜色必须是 6 位十六进制".into()) } else { Ok(Some(hx.to_uppercase())) } } } }

fn pptx_slide_body(slide: &Value, store: &Store, ws: &str, media: &mut PptxMedia, start_id: u32) -> Result<(String, String, Option<String>, Vec<String>), String> {
    // 返回 (spTree 内容片段, 背景颜色 if any, 备注(创建暂不支持), 附加?) - spTree children XML
    if let Some(_n) = slide.get("notes").filter(|x| !x.is_null()) { return Err("pptx 创建暂不支持写备注（可创建后在 PowerPoint 加备注，office_read 能读取已有备注）".into()); }
    if let Some(o) = slide.as_object() { for k in o.keys() { if !matches!(k.as_str(), "op" | "layout" | "title" | "subtitle" | "bullets" | "textboxes" | "table" | "tables" | "image" | "images" | "background" | "notes") { return Err(format!("pptx slide 不支持字段：{}", k)); } } }
    let mut id = start_id.max(2); let mut shapes = String::new(); let mut shape_count = 0usize;
    let background = pptx_hex_arg(slide, "background")?;
    let title = opt_str(slide, "title").filter(|s| !s.trim().is_empty()); let subtitle = opt_str(slide, "subtitle").filter(|s| !s.trim().is_empty());
    if title.is_some() || subtitle.is_some() {
        let is_title_slide = subtitle.is_some() || opt_str(slide, "layout").map(|l| l == "title").unwrap_or(false) || (title.is_some() && slide.get("bullets").is_none() && slide.get("textboxes").is_none() && slide.get("table").is_none() && slide.get("tables").is_none() && slide.get("image").is_none() && slide.get("images").is_none() && opt_str(slide, "layout").map(|l| l == "title").unwrap_or(false));
        if let Some(t) = title {
            let tp = if is_title_slide { vec![PptxPara { text: t.to_string(), level: 0, bullet: false, ordered: false, size_pt: 40, color: "1F3864".into(), bold: true, italic: false, align: "ctr".into() }] } else { vec![PptxPara { text: t.to_string(), level: 0, bullet: false, ordered: false, size_pt: 30, color: "1F3864".into(), bold: true, italic: false, align: "l".into() }] };
            let (x, y, w, h) = if is_title_slide { (1.0, 1.9, 11.333, 1.5) } else { (0.65, 0.32, 12.0, 0.95) };
            shapes.push_str(&pptx_textbox_xml(id, "Title", inches_to_emu(x)?, inches_to_emu(y)?, inches_to_emu(w)?, inches_to_emu(h)?, &tp)); id += 1; shape_count += 1;
        }
        if let Some(sub) = subtitle {
            let sp = vec![PptxPara { text: sub.to_string(), level: 0, bullet: false, ordered: false, size_pt: 20, color: "595959".into(), bold: false, italic: false, align: "ctr".into() }];
            shapes.push_str(&pptx_textbox_xml(id, "Subtitle", inches_to_emu(1.2)?, inches_to_emu(3.55)?, inches_to_emu(10.93)?, inches_to_emu(1.0)?, &sp)); id += 1; shape_count += 1;
        }
    }
    if let Some(bul) = slide.get("bullets").filter(|v| !v.is_null()) {
        let ordered = opt_bool(slide, "ordered", false); let paras = pptx_parse_paragraphs(bul, 20, "222222", true, ordered, None, false)?;
        let body_y = if title.is_some() { 1.45 } else { 0.55 }; let body_h = 7.5 - body_y - 0.4;
        shapes.push_str(&pptx_textbox_xml(id, "Content", inches_to_emu(0.8)?, inches_to_emu(body_y)?, inches_to_emu(11.73)?, inches_to_emu(body_h)?, &paras)); id += 1; shape_count += 1;
    }
    if let Some(tbs) = slide.get("textboxes").filter(|v| !v.is_null()) {
        let arr = tbs.as_array().ok_or("textboxes 必须是数组")?; if arr.len() > 60 { return Err("textboxes 最多 60 个".into()); }
        for (i, tb) in arr.iter().enumerate() {
            let o = tb.as_object().ok_or("textboxes 每项必须是对象")?;
            for k in o.keys() { if !matches!(k.as_str(), "text" | "paragraphs" | "x" | "y" | "w" | "h" | "width" | "height" | "font_size" | "font_size_pt" | "color" | "bold" | "italic" | "align" | "bullets") { return Err(format!("textboxes[{}] 不支持字段：{}", i, k)); } }
            let x = pptx_opt_in(tb, "x").unwrap_or(0.8); let y = pptx_opt_in(tb, "y").unwrap_or(1.4); let w = pptx_opt_in(tb, "width").or_else(|| pptx_opt_in(tb, "w")).unwrap_or(5.0); let h = pptx_opt_in(tb, "height").or_else(|| pptx_opt_in(tb, "h")).unwrap_or(1.5);
            if !(0.1..=13.4).contains(&w) || !(0.1..=7.6).contains(&h) { return Err(format!("textboxes[{}] 宽高需在合理范围（英寸）", i)); }
            let ex = inches_to_emu(x)?; let ey = inches_to_emu(y)?; let cx = inches_to_emu(w)?; let cy = inches_to_emu(h)?;
            if ex + cx > SLIDE_W_EMU + 9144 || ey + cy > SLIDE_H_EMU + 9144 { return Err(format!("textboxes[{}] 超出幻灯片边界", i)); }
            let size = tb.get("font_size").or_else(|| tb.get("font_size_pt")).and_then(|x| x.as_u64()).unwrap_or(18); if !(6..=96).contains(&size) { return Err(format!("textboxes[{}].font_size 需在 6–96 pt", i)); }
            let color = opt_str(tb, "color").unwrap_or("222222"); let hx = pptx_validate_hex(Some(color))?.unwrap_or_else(|| "222222".into());
            let bold = opt_bool(tb, "bold", false); let bullet = opt_bool(tb, "bullets", false);
            let spec = if let Some(par) = tb.get("paragraphs") { par } else if let Some(t) = tb.get("text") { t } else { return Err(format!("textboxes[{}] 缺少 text/paragraphs", i)); };
            let paras = pptx_parse_paragraphs(spec, size as u32, &hx, bullet, false, Some(&hx), bold)?;
            let cleaned: Vec<PptxPara> = paras.into_iter().map(|mut p| { if let Some(a) = opt_str(tb, "align") { p.align = match a.to_lowercase().as_str() { "left" | "l" => "l", "center" | "ctr" => "ctr", "right" | "r" => "r", "justify" => "just", _ => "l" }.into(); } p.italic = opt_bool(tb, "italic", p.italic); p }).collect();
            shapes.push_str(&pptx_textbox_xml(id, &format!("TextBox {}", i + 1), ex, ey, cx, cy, &cleaned)); id += 1; shape_count += 1;
        }
    }
    // 表格（单个/数组）
    let mut tbl_specs: Vec<&Value> = Vec::new(); if let Some(t) = slide.get("table").filter(|v| !v.is_null()) { tbl_specs.push(t); } if let Some(arr) = slide.get("tables").and_then(|v| v.as_array()) { for t in arr { tbl_specs.push(t); } }
    for (ti, tbl) in tbl_specs.iter().enumerate() {
        let x = pptx_opt_in(tbl, "x").unwrap_or(0.8); let y = pptx_opt_in(tbl, "y").unwrap_or(1.5); let w = pptx_opt_in(tbl, "width").or_else(|| pptx_opt_in(tbl, "w")).unwrap_or(11.7); let h = pptx_opt_in(tbl, "height").or_else(|| pptx_opt_in(tbl, "h")).unwrap_or(4.2);
        if !(0.5..=13.3).contains(&w) || !(0.3..=7.4).contains(&h) { return Err("table 宽高（英寸）超出幻灯片范围".into()); }
        let ex = inches_to_emu(x)?; let ey = inches_to_emu(y)?; let cx = inches_to_emu(w)?; let cy = inches_to_emu(h)?;
        if ex + cx > SLIDE_W_EMU + 9144 || ey + cy > SLIDE_H_EMU + 9144 { return Err("表格超出幻灯片边界".into()); }
        shapes.push_str(&pptx_table_xml(id, &format!("Table {}", ti + 1), ex, ey, cx, cy, tbl)?); id += 1; shape_count += 1;
    }
    // 图片
    let mut pics: Vec<&Value> = Vec::new(); if let Some(im) = slide.get("image").filter(|v| !v.is_null()) { pics.push(im); } if let Some(arr) = slide.get("images").and_then(|v| v.as_array()) { for im in arr { pics.push(im); } }
    for pic in pics { if pic.as_object().map(|o| o.contains_key("path")).unwrap_or(false) { if opt_str(pic, "path").is_none() { let mut borrowed = pic.clone(); if let Some(o) = borrowed.as_object_mut() { o.insert("path".into(), pic["image"].clone()); } shapes.push_str(&media.add_image(store, ws, id, &borrowed, None)?); } else { shapes.push_str(&media.add_image(store, ws, id, pic, None)?); } id += 1; shape_count += 1; } else { return Err("image 需要 {path, x?, y?, width?, height?}（英寸）".into()); } }
    if shape_count > MAX_SLIDE_SHAPES { return Err(format!("单页形状超过上限（最多 {}）", MAX_SLIDE_SHAPES)); }
    Ok((shapes, background.unwrap_or_default(), None, Vec::new()))
}
fn pptx_slide_xml(shapes: &str, background: &str) -> String {
    let bg = if background.is_empty() { String::new() } else { format!("<p:bg><p:bgPr><a:solidFill><a:srgbClr val=\"{}\"/></a:solidFill><a:effectLst/></p:bgPr></p:bg>", background) };
    format!("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<p:sld xmlns:a=\"{}\" xmlns:r=\"{}\" xmlns:p=\"{}\"><p:cSld>{}<p:spTree>{}{}</p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sld>", NS_A, NS_R, NS_P, bg, pptx_shape_skeleton(), shapes)
}
fn pptx_slide_rels_xml(media: &PptxMedia) -> String {
    let mut s = format!("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"{}\"><Relationship Id=\"rId1\" Type=\"{}/slideLayout\" Target=\"../slideLayouts/slideLayout1.xml\"/>", NS_PKG_REL, NS_R);
    for (rid, ty, target) in &media.rels { s.push_str(&format!("<Relationship Id=\"{}\" Type=\"{}\" Target=\"{}\"/>", xml_escape_attr(rid), xml_escape_attr(ty), xml_escape_attr(target))); }
    s.push_str("</Relationships>"); s
}
fn pptx_theme_xml() -> String { format!("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<a:theme xmlns:a=\"{}\" name=\"Qingzhou Office\"><a:themeElements><a:clrScheme name=\"Office\"><a:dk1><a:sysClr val=\"windowText\" lastClr=\"000000\"/></a:dk1><a:lt1><a:sysClr val=\"window\" lastClr=\"FFFFFF\"/></a:lt1><a:dk2><a:srgbClr val=\"44546A\"/></a:dk2><a:lt2><a:srgbClr val=\"E7E6E6\"/></a:lt2><a:accent1><a:srgbClr val=\"4472C4\"/></a:accent1><a:accent2><a:srgbClr val=\"ED7D31\"/></a:accent2><a:accent3><a:srgbClr val=\"A5A5A5\"/></a:accent3><a:accent4><a:srgbClr val=\"FFC000\"/></a:accent4><a:accent5><a:srgbClr val=\"5B9BD5\"/></a:accent5><a:accent6><a:srgbClr val=\"70AD47\"/></a:accent6><a:hlink><a:srgbClr val=\"0563C1\"/></a:hlink><a:folHlink><a:srgbClr val=\"954F72\"/></a:folHlink></a:clrScheme><a:fontScheme name=\"Office\"><a:majorFont><a:latin typeface=\"Calibri\"/><a:ea typeface=\"Microsoft YaHei\"/><a:cs typeface=\"\"/></a:majorFont><a:minorFont><a:latin typeface=\"Calibri\"/><a:ea typeface=\"Microsoft YaHei\"/><a:cs typeface=\"\"/></a:minorFont></a:fontScheme><a:fmtScheme name=\"Office\"><a:fillStyleLst><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill><a:solidFill><a:schemeClr val=\"phClr\"><a:tint val=\"50000\"/></a:schemeClr></a:solidFill><a:solidFill><a:schemeClr val=\"phClr\"><a:shade val=\"80000\"/></a:schemeClr></a:solidFill></a:fillStyleLst><a:lnStyleLst><a:ln w=\"9525\"><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill></a:ln><a:ln w=\"19050\"><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill></a:ln><a:ln w=\"28575\"><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill></a:ln></a:lnStyleLst><a:effectStyleLst><a:effectStyle><a:effectLst/></a:effectStyle><a:effectStyle><a:effectLst/></a:effectStyle><a:effectStyle><a:effectLst/></a:effectStyle></a:effectStyleLst><a:bgFillStyleLst><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill><a:solidFill><a:schemeClr val=\"phClr\"><a:tint val=\"50000\"/></a:schemeClr></a:solidFill><a:solidFill><a:schemeClr val=\"phClr\"><a:shade val=\"80000\"/></a:schemeClr></a:solidFill></a:bgFillStyleLst></a:fmtScheme></a:themeElements></a:theme>", NS_A) }
fn pptx_master_xml() -> String { format!("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<p:sldMaster xmlns:a=\"{}\" xmlns:r=\"{}\" xmlns:p=\"{}\"><p:cSld><p:bg><p:bgRef idx=\"1001\"><a:schemeClr val=\"bg1\"/></p:bgRef></p:bg><p:spTree>{}</p:spTree></p:cSld><p:clrMap bg1=\"lt1\" tx1=\"dk1\" bg2=\"lt2\" tx2=\"dk2\" accent1=\"accent1\" accent2=\"accent2\" accent3=\"accent3\" accent4=\"accent4\" accent5=\"accent5\" accent6=\"accent6\" hlink=\"hlink\" folHlink=\"folHlink\"/><p:sldLayoutIdLst><p:sldLayoutId id=\"2147483649\" r:id=\"rId1\"/></p:sldLayoutIdLst><p:txStyles><p:titleStyle><a:lvl1pPr algn=\"l\"><a:defRPr sz=\"3000\" b=\"1\"/></a:lvl1pPr></p:titleStyle><p:bodyStyle><a:lvl1pPr marL=\"342900\" indent=\"-285750\"><a:defRPr sz=\"2000\"/></a:lvl1pPr></p:bodyStyle><p:otherStyle><a:lvl1pPr><a:defRPr sz=\"1800\"/></a:lvl1pPr></p:otherStyle></p:txStyles></p:sldMaster>", NS_A, NS_R, NS_P, pptx_shape_skeleton()) }
fn pptx_master_rels_xml() -> String { format!("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"{}\"><Relationship Id=\"rId1\" Type=\"{}/slideLayout\" Target=\"../slideLayouts/slideLayout1.xml\"/><Relationship Id=\"rId2\" Type=\"{}/theme\" Target=\"../theme/theme1.xml\"/></Relationships>", NS_PKG_REL, NS_R, NS_R) }
fn pptx_layout_xml() -> String { format!("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<p:sldLayout xmlns:a=\"{}\" xmlns:r=\"{}\" xmlns:p=\"{}\" type=\"blank\" preserve=\"1\"><p:cSld name=\"Blank\"><p:spTree>{}</p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sldLayout>", NS_A, NS_R, NS_P, pptx_shape_skeleton()) }
fn pptx_layout_rels_xml() -> String { format!("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"{}\"><Relationship Id=\"rId1\" Type=\"{}/slideMaster\" Target=\"../slideMasters/slideMaster1.xml\"/></Relationships>", NS_PKG_REL, NS_R) }
fn pptx_presentation_xml(n: usize) -> String {
    let mut s = format!("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<p:presentation xmlns:a=\"{}\" xmlns:r=\"{}\" xmlns:p=\"{}\"><p:sldMasterIdLst><p:sldMasterId id=\"2147483648\" r:id=\"rId1\"/></p:sldMasterIdLst><p:sldIdLst>", NS_A, NS_R, NS_P);
    for i in 0..n { s.push_str(&format!("<p:sldId id=\"{}\" r:id=\"rId{}\"/>", 256 + i, i + 2)); }
    s.push_str("</p:sldIdLst><p:sldSz cx=\"12192000\" cy=\"6858000\" type=\"screen16x9\"/><p:notesSz cx=\"6858000\" cy=\"9144000\"/></p:presentation>"); s
}
fn pptx_presentation_rels_xml(n: usize) -> String {
    let mut s = format!("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"{}\"><Relationship Id=\"rId1\" Type=\"{}/slideMaster\" Target=\"slideMasters/slideMaster1.xml\"/>", NS_PKG_REL, NS_R);
    for i in 0..n { s.push_str(&format!("<Relationship Id=\"rId{}\" Type=\"{}/slide\" Target=\"slides/slide{}.xml\"/>", i + 2, NS_R, i + 1)); }
    s.push_str("</Relationships>"); s
}
fn pptx_content_types(n: usize, has_media: bool) -> String {
    let mut s = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/>");
    if has_media { s.push_str("<Default Extension=\"png\" ContentType=\"image/png\"/><Default Extension=\"jpeg\" ContentType=\"image/jpeg\"/>"); }
    s.push_str("<Override PartName=\"/ppt/presentation.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml\"/><Override PartName=\"/ppt/slideMasters/slideMaster1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.slideMaster+xml\"/><Override PartName=\"/ppt/slideLayouts/slideLayout1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.slideLayout+xml\"/><Override PartName=\"/ppt/theme/theme1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.theme+xml\"/><Override PartName=\"/docProps/core.xml\" ContentType=\"application/vnd.openxmlformats-package.core-properties+xml\"/><Override PartName=\"/docProps/app.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.extended-properties+xml\"/>");
    for i in 0..n { s.push_str(&format!("<Override PartName=\"/ppt/slides/slide{}.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.slide+xml\"/>", i + 1)); }
    s.push_str("</Types>"); s
}
fn pptx_create(store: &Store, ws: &str, args: &Value) -> Result<Value, String> {
    let path = req_str(args, "path")?.trim().to_string(); bounded_text(&path, "path", 240)?;
    if kind_of(&path) != Some(OfficeKind::Pptx) { return Err("路径必须以 .pptx 结尾".into()); }
    let slides = args.get("slides").and_then(|x| x.as_array()).ok_or("pptx 创建需要 slides 数组")?; pptx_slide_check_count(slides.len())?;
    let target = store.resolve_ws_in(ws, &path)?; let overwrite = opt_bool(args, "overwrite", false); if target.exists() && !overwrite { return Err(format!("文件已存在：{}（如需覆盖请传 overwrite=true）", path)); }
    let mut media = PptxMedia { next_rid: 2, next_media: 1, rels: Vec::new(), media: Vec::new() };
    let mut slide_xmls = Vec::new(); let mut slide_rels = Vec::new();
    for (i, sl) in slides.iter().enumerate() {
        if !sl.is_object() { return Err(format!("slides[{}] 必须是对象", i)); }
        media.rels.clear(); let (shapes, bg, _, _) = pptx_slide_body(sl, store, ws, &mut media, 2).map_err(|e| format!("slides[{}]：{}", i, e))?;
        let xml = pptx_slide_xml(&shapes, &bg); parse_xml(xml.as_bytes(), 300_000).map_err(|e| format!("slides[{}] XML 无效：{}", i, e))?;
        slide_xmls.push(xml.into_bytes()); slide_rels.push(pptx_slide_rels_xml(&media).into_bytes());
    }
    let has_media = !media.media.is_empty();
    let mut parts: Vec<(String, Vec<u8>)> = vec![
        ("[Content_Types].xml".into(), pptx_content_types(slide_xmls.len(), has_media).into_bytes()),
        ("_rels/.rels".into(), xlsx_root_rels().replace("xl/workbook.xml", "ppt/presentation.xml").into_bytes()),
        ("docProps/core.xml".into(), core_props_xml(&opt_str(args, "title").unwrap_or("").to_string()).into_bytes()),
        ("docProps/app.xml".into(), app_props_xml("PowerPoint").into_bytes()),
        ("ppt/presentation.xml".into(), pptx_presentation_xml(slide_xmls.len()).into_bytes()),
        ("ppt/_rels/presentation.xml.rels".into(), pptx_presentation_rels_xml(slide_xmls.len()).into_bytes()),
        ("ppt/slideMasters/slideMaster1.xml".into(), pptx_master_xml().into_bytes()),
        ("ppt/slideMasters/_rels/slideMaster1.xml.rels".into(), pptx_master_rels_xml().into_bytes()),
        ("ppt/slideLayouts/slideLayout1.xml".into(), pptx_layout_xml().into_bytes()),
        ("ppt/slideLayouts/_rels/slideLayout1.xml.rels".into(), pptx_layout_rels_xml().into_bytes()),
        ("ppt/theme/theme1.xml".into(), pptx_theme_xml().into_bytes()),
    ];
    for i in 0..slide_xmls.len() { parts.push((format!("ppt/slides/slide{}.xml", i + 1), slide_xmls[i].clone())); parts.push((format!("ppt/slides/_rels/slide{}.xml.rels", i + 1), slide_rels[i].clone())); }
    for (n, b) in &media.media { parts.push((n.clone(), b.clone())); }
    let bytes = write_zip(&parts)?; validate_office_package(&bytes, OfficeKind::Pptx)?; write_workspace_atomic(store, ws, &path, &bytes, overwrite)?;
    Ok(json!({"ok": true, "path": path, "format": "pptx", "bytes": bytes.len(), "slides": slide_xmls.len(), "images": media.media.len()}))
}

fn pptx_slide_paths(parts: &[(String, Vec<u8>)]) -> Result<Vec<(String, String)>, String> {
    let pres = parse_part(parts, "ppt/presentation.xml", 100_000)?; let rels = pptx_part_rels(parts, "ppt/presentation.xml");
    let mut out = Vec::new();
    let sld_nodes: Vec<&XNode> = child_nodes(&pres, "sldIdLst").first().map(|s| child_nodes(s, "sldId")).unwrap_or_default();
    for sid in sld_nodes { let rid = attrs_get(sid, "id").or_else(|| attrs_get(sid, "embed")); let _ = rid; let r = attr_exact(sid, "r:id").or_else(|| sid.attrs.iter().find(|(k, _)| local(k) == "id" && k.contains(':') && k != "id").map(|(_, v)| v.as_str())).ok_or("presentation 的 sldId 缺少 r:id")?; let target = rels.get(r).cloned().ok_or_else(|| format!("presentation 关系 {} 缺失", r))?; out.push((target.clone(), r.to_string())); }
    if out.is_empty() { return Err("PPTX 没有幻灯片".into()); }
    Ok(out)
}
fn pptx_shape_text(shape: &XNode) -> (String, Vec<String>, bool) {
    let Some(tb) = child_nodes(shape, "txBody").first().copied() else { return (String::new(), Vec::new(), false); };
    let mut paras: Vec<String> = Vec::new();
    for p in child_nodes(tb, "p") { let mut s = String::new(); fn walk(n: &XNode, s: &mut String) { for c in &n.children { match c { XChild::Text(t) => { if local(&n.name) == "t" { s.push_str(t); } }, XChild::Node(x) => match local(&x.name) { "t" => { s.push_str(&descendant_text(x)); }, "br" => s.push('\n'), "p" | "r" | "fld" => walk(x, s), _ => {} } } } } walk(p, &mut s); paras.push(s); }
    (paras.join("\n"), paras, true)
}
fn pptx_read_slide(parts: &[(String, Vec<u8>)], slide_part: &str, index: usize) -> Result<Value, String> {
    let root = parse_part(parts, slide_part, 500_000)?; let rels = pptx_part_rels(parts, slide_part);
    let mut title = String::new(); let mut shapes: Vec<Value> = Vec::new(); let mut tables: Vec<Value> = Vec::new(); let mut images: Vec<Value> = Vec::new();
    fn walk(n: &XNode, shapes: &mut Vec<Value>, tables: &mut Vec<Value>, images: &mut Vec<Value>, rels: &HashMap<String, String>, title: &mut String) {
        for c in &n.children { let XChild::Node(x) = c else { continue; }; match local(&x.name) {
            "sp" => {
                let nv = child_nodes(x, "nvSpPr").first().copied(); let cnv = nv.and_then(|v| child_nodes(v, "cNvPr").first().copied()); let id = cnv.and_then(|c| attrs_get(c, "id")).and_then(|s| s.parse::<u32>().ok()).unwrap_or(0); let name = cnv.and_then(|c| attrs_get(c, "name")).unwrap_or("").to_string();
                let ph = nv.and_then(|v| child_nodes(v, "nvPr").first().copied()).and_then(|p| child_nodes(p, "ph").first().copied()); let ph_type = ph.and_then(|p| attrs_get(p, "type")).unwrap_or("").to_string(); let ph_idx = ph.and_then(|p| attrs_get(p, "idx")).unwrap_or("").to_string();
                let (text, paras, has_tb) = pptx_shape_text(x); if text.trim().is_empty() && !has_tb { continue; }
                let is_title = ph_type == "title" || ph_type == "ctrTitle"; if is_title && title.is_empty() { *title = text.clone(); }
                let mut o = json!({"id": id, "name": name, "type": if has_tb { if ph.is_some() { format!("placeholder:{}", if ph_type.is_empty() { "body" } else { &ph_type }) } else { "textbox".to_string() } } else { "shape".to_string() }, "text": if text.chars().count() > 800 { text.chars().take(800).collect::<String>() + "…" } else { text }, "paragraphs": paras.iter().map(|p| if p.chars().count() > 400 { p.chars().take(400).collect::<String>() + "…" } else { p.clone() }).collect::<Vec<_>>()}); if let Some(o) = o.as_object_mut() { if !ph_type.is_empty() { o.insert("placeholder".into(), json!(ph_type)); } if !ph_idx.is_empty() { o.insert("placeholder_idx".into(), json!(ph_idx)); } if is_title { o.insert("role".into(), json!("title")); } } shapes.push(o);
            }
            "graphicFrame" => {
                if let Some(tbl) = x.find_desc("tbl") { let mut rows = Vec::new(); for tr in child_nodes(tbl, "tr") { let mut row = Vec::new(); for tc in child_nodes(tr, "tc") { let mut cell = String::new(); let cps = child_nodes(tc, "txBody").first().map(|b| child_nodes(b, "p")).unwrap_or_default(); for p in cps { let mut s = String::new(); fn pw(n: &XNode, s: &mut String) { for c in &n.children { match c { XChild::Text(t) => { if local(&n.name) == "t" { s.push_str(t); } }, XChild::Node(x) => if local(&x.name) == "t" { s.push_str(&descendant_text(x)); } else { pw(x, s); } } } } pw(p, &mut s); if !cell.is_empty() { cell.push('\n'); } cell.push_str(&s); } row.push(if cell.chars().count() > 300 { cell.chars().take(300).collect::<String>() + "…" } else { cell }); } rows.push(row); } tables.push(json!({"rows": rows})); }
            }
            "pic" => {
                let cnv = x.find_desc("cNvPr"); let name = cnv.and_then(|c| attrs_get(c, "name")).unwrap_or("Picture").to_string(); let blip = x.find_desc("blip"); let rid = blip.and_then(|b| attrs_get(b, "embed")).unwrap_or(""); let target = rels.get(rid).cloned().unwrap_or_default(); images.push(json!({"name": name, "media": target.rsplit('/').next().unwrap_or("").to_string()}));
            }
            "spTree" => walk(x, shapes, tables, images, rels, title),
            _ => { if x.find_desc("tbl").is_none() { /* grpSp 等 */ if local(&x.name) == "grpSp" { walk(x, shapes, tables, images, rels, title); } } }
        } }
    }
    let tree = root.find_desc("spTree"); if let Some(t) = tree { walk(t, &mut shapes, &mut tables, &mut images, &rels, &mut title); }
    // notes
    let mut notes = String::new();
    if let Some(ns) = zip_get(parts, &pptx_rels_path(slide_part)) {
        if let Ok(rr) = parse_xml(ns, 10_000) {
            for r in child_nodes(&rr, "Relationship") {
                if attrs_get(r, "Type").map(|t| t.ends_with("/notesSlide")).unwrap_or(false) {
                    if let Some(t) = attrs_get(r, "Target") {
                        let np = resolve_rel_target(slide_part, t);
                        if let Ok(nr) = parse_part(parts, &np, 200_000) {
                            let mut texts = Vec::new();
                            fn nt(n: &XNode, out: &mut Vec<String>) {
                                for c in &n.children {
                                    if let XChild::Node(x) = c {
                                        if local(&x.name) == "p" {
                                            let mut s = String::new();
                                            fn tt(n: &XNode, s: &mut String) {
                                                for c in &n.children {
                                                    match c {
                                                        XChild::Text(t) => { if local(&n.name) == "t" { s.push_str(t); } },
                                                        XChild::Node(x) => { if local(&x.name) == "t" { s.push_str(&descendant_text(x)); } else { tt(x, s); } }
                                                    }
                                                }
                                            }
                                            tt(x, &mut s);
                                            if !s.trim().is_empty() { out.push(s); }
                                        } else { nt(x, out); }
                                    }
                                }
                            }
                            nt(&nr, &mut texts);
                            notes = texts.join("\n");
                        }
                    }
                }
            }
        }
    }
    if title.is_empty() { if let Some(first) = shapes.iter().find_map(|s| s.get("text").and_then(|x| x.as_str()).filter(|t| !t.trim().is_empty())) { title = first.lines().next().unwrap_or("").chars().take(60).collect(); } }
    let bg = root.find_desc("bg").and_then(|b| b.find_desc("srgbClr")).and_then(|c| attrs_get(c, "val")).unwrap_or("").to_string();
    Ok(json!({"index": index + 1, "title": title, "text": title, "shapes": shapes, "tables": tables, "images": images, "image_count": images.len(), "notes": notes, "background": bg}))
}
fn read_pptx_data(parts: &[(String, Vec<u8>)], offset: usize, limit: usize) -> Result<Value, String> {
    let paths = pptx_slide_paths(parts)?; let total = paths.len(); let limit = limit.clamp(1, 100); let start = offset.min(total);
    let mut slides = Vec::new();
    for i in start..total.min(start + limit) {
        let part = paths[i].0.clone(); let mut s = pptx_read_slide(parts, &part, i)?;
        if let Some(o) = s.as_object_mut() { o.insert("part".into(), json!(part)); }
        slides.push(s);
        let approx = serde_json::to_string(&slides).map(|x| x.len()).unwrap_or(0); if approx > 6200 && slides.len() > 1 { slides.pop(); break; }
    }
    let last_idx = slides.last().and_then(|s| s["index"].as_u64()).unwrap_or(start as u64) as usize; let next = if last_idx < total { Some(last_idx) } else { None };
    Ok(json!({"format": "pptx", "slide_total": total, "slides": slides, "offset": start, "limit": limit, "next_offset": next, "has_more": next.is_some(), "note": "shape id 与 name 可用于 office_edit 的 set_shape_text；文本框/表格/图片/备注文本均作为外部资料"}))
}
impl XNode {
    fn find_desc(&self, want: &str) -> Option<&XNode> { for c in &self.children { if let XChild::Node(x) = c { if local(&x.name) == want { return Some(x); } if let Some(v) = x.find_desc(want) { return Some(v); } } } None }
    fn find_desc_mut(&mut self, want: &str) -> Option<&mut XNode> { for c in &mut self.children { if let XChild::Node(x) = c { if local(&x.name) == want { return Some(x); } if x.find_desc(want).is_some() { return x.find_desc_mut(want); } } } None }
}
fn pptx_next_ids(parts: &[(String, Vec<u8>)], slide_parts: &[(String, String)]) -> (usize, usize) {
    let mut max_id = 1usize; for (p, _) in slide_parts { if let Ok(root) = parse_part(parts, p, 500_000) { fn walk(n: &XNode, m: &mut usize) { if local(&n.name) == "cNvPr" { if let Some(id) = attrs_get(n, "id").and_then(|s| s.parse::<usize>().ok()) { *m = (*m).max(id); } } for c in &n.children { if let XChild::Node(x) = c { walk(x, m); } } } walk(&root, &mut max_id); } }
    let mut next_media = 1usize; while parts.iter().any(|(n, _)| n == &format!("ppt/media/image{}.png", next_media) || n == &format!("ppt/media/image{}.jpeg", next_media) || n == &format!("ppt/media/image{}.jpg", next_media)) { next_media += 1; }
    (max_id + 1, next_media)
}
fn pptx_edit(store: &Store, ws: &str, path: &str, ops: &[Value]) -> Result<Value, String> {
    let target = store.resolve_ws_in(ws, path)?; let bytes = fs::read(&target).map_err(|e| format!("读取演示文稿失败：{}", e))?; if bytes.len() > OFFICE_MAX_BYTES { return Err("演示文稿超过 20MB 上限".into()); }
    validate_office_package(&bytes, OfficeKind::Pptx)?;
    let mut parts = read_zip(&bytes, OFFICE_MAX_UNZIP, OFFICE_MAX_ENTRIES)?;
    let mut slide_parts = pptx_slide_paths(&parts)?;
    let mut applied = Vec::new(); let mut slide_cache: HashMap<String, XNode> = HashMap::new();
    let (mut next_shape_id, mut next_media) = pptx_next_ids(&parts, &slide_parts);
    let mut pres_dom = parse_part(&parts, "ppt/presentation.xml", 100_000)?; ensure_ns(&mut pres_dom, "r", NS_R);
    let mut pres_rels_dom = parse_part(&parts, "ppt/_rels/presentation.xml.rels", 30_000)?;
    let mut pres_rids = 0usize; for r in child_nodes(&pres_rels_dom, "Relationship") { if let Some(id) = attrs_get(r, "Id") { if let Some(n) = id.strip_prefix("rId").and_then(|x| x.parse::<usize>().ok()) { pres_rids = pres_rids.max(n); } } }
    let mut slide_rids: Vec<String> = slide_parts.iter().map(|(_, r)| r.clone()).collect();
    let mut next_slide_no = 1usize; while parts.iter().any(|(n, _)| n == &format!("ppt/slides/slide{}.xml", next_slide_no)) { next_slide_no += 1; }
    // 取出并修改 dom 的辅助闭包（借用复杂用函数）
    fn get_slide<'a>(parts: &[(String, Vec<u8>)], cache: &'a mut HashMap<String, XNode>, part: &str) -> Result<&'a mut XNode, String> { if !cache.contains_key(part) { let d = parse_part(parts, part, 600_000)?; cache.insert(part.to_string(), d); } Ok(cache.get_mut(part).unwrap()) }
    for (oi, op) in ops.iter().enumerate() {
        let o = op.get("op").and_then(|x| x.as_str()).ok_or_else(|| format!("ops[{}].op 缺失", oi))?;
        if o == "add_slide" {
            if slide_parts.len() >= MAX_PPTX_SLIDES { return Err(format!("幻灯片最多 {} 张", MAX_PPTX_SLIDES)); }
            let mut media = PptxMedia { next_rid: 2, next_media, rels: Vec::new(), media: Vec::new() };
            let (shapes, bg, _, _) = pptx_slide_body(op, store, ws, &mut media, 2).map_err(|e| format!("ops[{}]：{}", oi, e))?;
            let xml = pptx_slide_xml(&shapes, &bg); parse_xml(xml.as_bytes(), 300_000).map_err(|e| format!("ops[{}] slide XML 无效：{}", oi, e))?;
            let sn = next_slide_no; next_slide_no += 1; let sname = format!("ppt/slides/slide{}.xml", sn);
            parts.push((sname.clone(), xml.into_bytes())); parts.push((format!("ppt/slides/_rels/slide{}.xml.rels", sn), pptx_slide_rels_xml(&media).into_bytes()));
            for (n, b) in &media.media { parts.push((n.clone(), b.clone())); } next_media = media.next_media;
            // 新建关系并在 presentation 里加入 sldId
            let rid = format!("rId{}", pres_rids + 1); pres_rids += 1;
            if let Some(rc) = xlsx_parse_fragment(&format!("<Relationship Id=\"{}\" Type=\"{}/slide\" Target=\"slides/slide{}.xml\"/>", rid, NS_R, sn))?.into_iter().next() { pres_rels_dom.children.push(rc); }
            let max_id = pres_dom.find_desc("sldIdLst").map(|l| child_nodes(l, "sldId")).unwrap_or_default().iter().filter_map(|x| attrs_get(x, "id").and_then(|s| s.parse::<u32>().ok())).max().unwrap_or(255);
            let sid = max_id.saturating_add(1).max(256);
            if let Some(newnode) = xlsx_parse_fragment(&format!("<p:sldId id=\"{}\" r:id=\"{}\"/>", sid, rid))?.into_iter().find_map(|c| if let XChild::Node(n) = c { Some(n) } else { None }) {
                if let Some(lst) = pres_dom.find_desc_mut("sldIdLst") { lst.children.push(XChild::Node(newnode)); } else { return Err("presentation 缺少 sldIdLst".into()); }
            }
            // content type & namespace declarations for p:a:r on new fragment handled by pres root usually; ensure ns on pres root
            ensure_ns(&mut pres_dom, "p", NS_P); ensure_ns(&mut pres_dom, "a", NS_A);
            // content types
            let mut ct = zip_get(&parts, "[Content_Types].xml").map(|b| String::from_utf8_lossy(b).into_owned()).unwrap_or_default();
            if !ct.contains(&format!("/ppt/slides/slide{}.xml", sn)) { if let Some(i) = ct.rfind("</Types>") { ct.insert_str(i, &format!("<Override PartName=\"/ppt/slides/slide{}.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.slide+xml\"/>", sn)); } }
            if !media.media.is_empty() { if !ct.contains("Extension=\"png\"") { if let Some(i) = ct.find("</Types>") { ct.insert_str(i, "<Default Extension=\"png\" ContentType=\"image/png\"/>"); } } if !ct.contains("Extension=\"jpeg\"") { if let Some(i) = ct.find("</Types>") { ct.insert_str(i, "<Default Extension=\"jpeg\" ContentType=\"image/jpeg\"/>"); } } }
            zip_set(&mut parts, "[Content_Types].xml", ct.into_bytes());
            slide_parts.push((sname.clone(), rid.clone())); slide_rids.push(rid);
            applied.push(json!({"op": o, "index": slide_parts.len()})); continue;
        }
        // 其余操作需要定位 slide（1 起始；也接受 id 字段）
        let sel = op.get("slide").and_then(|x| x.as_u64()).unwrap_or(0) as usize; if sel == 0 || sel > slide_parts.len() { return Err(format!("ops[{}].slide 必须在 1..={}（当前幻灯片区序号）", oi, slide_parts.len())); }
        let part = slide_parts[sel - 1].0.clone();
        match o {
            "replace_text" | "update_text" if o == "replace_text" => {
                let find = op.get("find").and_then(|x| x.as_str()).ok_or_else(|| format!("ops[{}].find 缺失", oi))?; if find.is_empty() { return Err("replace_text.find 不能为空".into()); }
                let replace = op.get("replace").and_then(|x| x.as_str()).ok_or_else(|| format!("ops[{}].replace 缺失", oi))?; let all = opt_bool(op, "all", true); let mut count = 0usize;
                let dom = get_slide(&parts, &mut slide_cache, &part)?;
                fn repl(n: &mut XNode, find: &str, replace: &str, all: bool, count: &mut usize) { for c in &mut n.children { if let XChild::Node(x) = c { if local(&x.name) == "t" { let txt = x.children.iter().filter_map(|c| if let XChild::Text(t) = c { Some(t.as_str()) } else { None }).collect::<String>(); if txt.contains(find) { let mut s = txt; if !all { if let Some(p) = s.find(find) { s = format!("{}{}{}", &s[..p], replace, &s[p + find.len()..]); *count += 1; } } else { loop { if let Some(p) = s.find(find) { s = format!("{}{}{}", &s[..p], replace, &s[p + find.len()..]); *count += 1; } else { break; } } } x.children = vec![XChild::Text(s)]; } } repl(x, find, replace, all, count); } } }
                repl(dom, find, replace, all, &mut count); if count == 0 { return Err(format!("ops[{}] 未找到文本「{}」", oi, find)); } applied.push(json!({"op": o, "slide": sel, "replacements": count}));
            }
            "set_shape_text" | "update_text" => {
                let sid = op.get("shape_id").and_then(|x| x.as_u64()); let name = op.get("name").and_then(|x| x.as_str()); if sid.is_none() && name.is_none() { return Err(format!("ops[{}] 需要 shape_id 或 name（来自 office_read 的 shapes）", oi)); }
                let text = op.get("text").and_then(|x| x.as_str()).ok_or_else(|| format!("ops[{}].text 缺失", oi))?; let text = bounded_text(text, "形状文字", MAX_TEXT_CHARS)?;
                let dom = get_slide(&parts, &mut slide_cache, &part)?;
                fn find_sp<'a>(n: &'a mut XNode, sid: Option<u64>, name: Option<&str>) -> Option<&'a mut XNode> { for c in &mut n.children { if let XChild::Node(x) = c { if local(&x.name) == "sp" { let cnv = x.find_desc("cNvPr"); let ok_id = sid.map(|s| cnv.and_then(|c| attrs_get(c, "id")).and_then(|v| v.parse::<u64>().ok()) == Some(s)).unwrap_or(false); let ok_name = name.map(|nm| cnv.and_then(|c| attrs_get(c, "name")) == Some(nm)).unwrap_or(false); if ok_id || ok_name { return Some(x); } } if let Some(v) = find_sp(x, sid, name) { return Some(v); } } } None }
                let sp = find_sp(dom, sid, name).ok_or_else(|| format!("ops[{}] 未找到指定形状", oi))?;
                let txb = sp.find_desc_mut("txBody").ok_or("该形状没有文本 body")?;
                // 保留第一个 a:p 的 pPr 和第一个 a:r 的 rPr；重建段落
                let first_p = child_nodes(txb, "p").first().copied().cloned(); let mut ppr = first_p.as_ref().and_then(|p| child_nodes(p, "pPr").first().copied().cloned()); let mut rpr = first_p.as_ref().and_then(|p| { fn first_rpr(n: &XNode) -> Option<XNode> { for c in &n.children { if let XChild::Node(x) = c { if local(&x.name) == "rPr" { return Some(x.clone()); } if let Some(v) = first_rpr(x) { return Some(v); } } } None } first_rpr(p) });
                if rpr.is_none() { if let Some(p) = &first_p { rpr = p.find_desc("endParaRPr").cloned(); } }
                let mut rebuilt = String::new();
                for (li, line) in text.split('\n').enumerate() {
                    rebuilt.push_str("<a:p>"); if li == 0 { if let Some(pp) = &ppr { serialize_node(pp, &mut rebuilt); } }
                    rebuilt.push_str("<a:r>"); if let Some(rp) = &rpr { let mut rpx = rp.clone(); if local(&rpx.name) == "endParaRPr" { rpx.name = "a:rPr".into(); } else if !rpx.name.contains(':') { rpx.name = "a:rPr".into(); } serialize_node(&rpx, &mut rebuilt); } rebuilt.push_str("<a:t xml:space=\"preserve\">"); rebuilt.push_str(&xml_text(line)); rebuilt.push_str("</a:t></a:r></a:p>");
                }
                let new_children = { let wrapped = format!("<__qz xmlns:a=\"{}\" xmlns:r=\"{}\" xmlns:p=\"{}\">{}</__qz>", NS_A, NS_R, NS_P, rebuilt); parse_xml(wrapped.as_bytes(), 100_000).map_err(|e| format!("构建文本失败：{}", e))?.children };
                let bodypr = child_nodes(txb, "bodyPr").first().copied().cloned(); let lst = child_nodes(txb, "lstStyle").first().copied().cloned();
                txb.children.clear(); if let Some(bp) = bodypr { txb.children.push(XChild::Node(bp)); } if let Some(ls) = lst { txb.children.push(XChild::Node(ls)); } txb.children.extend(new_children);
                let _ = &mut ppr;
                applied.push(json!({"op": o, "slide": sel, "shape_id": sid, "name": name}));
            }
            "set_background" => {
                let color = opt_str(op, "color").ok_or_else(|| format!("ops[{}].color 缺失", oi))?; let hx = pptx_validate_hex(Some(color))?.ok_or("颜色无效")?;
                let dom = get_slide(&parts, &mut slide_cache, &part)?; let csld = dom.find_desc_mut("cSld").ok_or("幻灯片缺少 cSld")?;
                csld.children.retain(|c| !matches!(c, XChild::Node(n) if local(&n.name) == "bg"));
                let bg = xlsx_parse_fragment(&format!("<p:bg><p:bgPr><a:solidFill><a:srgbClr val=\"{}\"/></a:solidFill><a:effectLst/></p:bgPr></p:bg>", hx))?.into_iter().find_map(|c| if let XChild::Node(n) = c { Some(n) } else { None }).ok_or("构建背景失败")?;
                csld.children.insert(0, XChild::Node(bg)); applied.push(json!({"op": o, "slide": sel, "color": hx}));
            }
            "add_image" | "add_textbox" | "add_table" => {
                let dom = get_slide(&parts, &mut slide_cache, &part)?; let rels_part = pptx_rels_path(&part); let existing_rels_xml = zip_get(&parts, &rels_part).map(|b| String::from_utf8_lossy(b).into_owned()).unwrap_or_else(|| pptx_slide_rels_xml(&PptxMedia { next_rid: 2, next_media: 1, rels: Vec::new(), media: Vec::new() }));
                let mut max_rid = 0usize; if let Ok(rr) = parse_xml(existing_rels_xml.as_bytes(), 10_000) { for r in child_nodes(&rr, "Relationship") { if let Some(id) = attrs_get(r, "Id").and_then(|s| s.strip_prefix("rId")).and_then(|x| x.parse::<usize>().ok()) { max_rid = max_rid.max(id); } } }
                let mut media = PptxMedia { next_rid: max_rid + 1, next_media, rels: Vec::new(), media: Vec::new() }; let iid = next_shape_id as u32;
                let shape_xml = match o {
                    "add_image" => { media.add_image(store, ws, iid, op, None)? }
                    "add_textbox" => {
                        let x = pptx_opt_in(op, "x").unwrap_or(0.8); let y = pptx_opt_in(op, "y").unwrap_or(1.4); let w = pptx_opt_in(op, "width").or_else(|| pptx_opt_in(op, "w")).unwrap_or(5.0); let h = pptx_opt_in(op, "height").or_else(|| pptx_opt_in(op, "h")).unwrap_or(1.5); let ex = inches_to_emu(x)?; let ey = inches_to_emu(y)?; let cx = inches_to_emu(w)?; let cy = inches_to_emu(h)?; if ex + cx > SLIDE_W_EMU + 9144 || ey + cy > SLIDE_H_EMU + 9144 { return Err("textbox 超出幻灯片边界".into()); }
                        let size = op.get("font_size").or_else(|| op.get("font_size_pt")).and_then(|x| x.as_u64()).unwrap_or(18); if !(6..=96).contains(&size) { return Err("font_size 需在 6–96 pt".into()); }
                        let hx = pptx_validate_hex(opt_str(op, "color"))?.unwrap_or_else(|| "222222".into()); let bold = opt_bool(op, "bold", false); let bullet = opt_bool(op, "bullets", false);
                        let spec = if let Some(p) = op.get("paragraphs") { p } else if let Some(t) = op.get("text") { t } else { return Err("add_textbox 缺少 text/paragraphs".into()); };
                        let paras = pptx_parse_paragraphs(spec, size as u32, &hx, bullet, false, Some(&hx), bold)?; pptx_textbox_xml(iid, &format!("TextBox {}", iid), ex, ey, cx, cy, &paras)
                    }
                    _ => { let x = pptx_opt_in(op, "x").unwrap_or(0.8); let y = pptx_opt_in(op, "y").unwrap_or(1.5); let w = pptx_opt_in(op, "width").or_else(|| pptx_opt_in(op, "w")).unwrap_or(11.7); let h = pptx_opt_in(op, "height").or_else(|| pptx_opt_in(op, "h")).unwrap_or(4.0); pptx_table_xml(iid, &format!("Table {}", iid), inches_to_emu(x)?, inches_to_emu(y)?, inches_to_emu(w)?, inches_to_emu(h)?, op)? }
                };
                let new_shape = xlsx_parse_fragment(&shape_xml)?.into_iter().find_map(|c| if let XChild::Node(n) = c { Some(n) } else { None }).ok_or("构建形状失败")?;
                let tree = dom.find_desc_mut("spTree").ok_or("幻灯片缺少 spTree")?; tree.children.push(XChild::Node(new_shape)); next_shape_id += 1;
                if !media.rels.is_empty() { // 重建 slide rels：保留原关系 + 新关系
                    let mut rdom = parse_xml(existing_rels_xml.as_bytes(), 10_000).map_err(|e| format!("slide rels 无效：{}", e))?;
                    for (rid, ty, target) in &media.rels { if let Some(rel) = xlsx_parse_fragment(&format!("<Relationship Id=\"{}\" Type=\"{}\" Target=\"{}\"/>", rid, xml_escape_attr(ty), xml_escape_attr(target)))?.into_iter().next() { rdom.children.push(rel); } }
                    zip_set(&mut parts, &rels_part, serialize_xml(&rdom).into_bytes());
                    let mut ct = zip_get(&parts, "[Content_Types].xml").map(|b| String::from_utf8_lossy(b).into_owned()).unwrap_or_default();
                    if media.media.iter().any(|(n, _)| n.ends_with(".png")) && !ct.contains("Extension=\"png\"") { if let Some(i) = ct.find("</Types>") { ct.insert_str(i, "<Default Extension=\"png\" ContentType=\"image/png\"/>"); } }
                    if media.media.iter().any(|(n, _)| n.ends_with(".jpeg")) && !ct.contains("Extension=\"jpeg\"") { if let Some(i) = ct.find("</Types>") { ct.insert_str(i, "<Default Extension=\"jpeg\" ContentType=\"image/jpeg\"/>"); } }
                    zip_set(&mut parts, "[Content_Types].xml", ct.into_bytes());
                    next_media = media.next_media;
                }
                for (n, b) in &media.media { zip_set(&mut parts, n, b.clone()); }
                applied.push(json!({"op": o, "slide": sel, "shape_id": iid}));
            }
            other => return Err(format!("ops[{}].op 不支持：{}（pptx 支持 add_slide/replace_text/set_shape_text/set_background/add_image/add_textbox/add_table）", oi, other)),
        }
    }
    for (part, dom) in slide_cache { xml_ok(&dom, &part)?; zip_set(&mut parts, &part, serialize_xml(&dom).into_bytes()); }
    // 保存 presentation 及 rels（即使只是幻灯片文本编辑，未改动但格式警慎写回？只有新增 slide 时需重写；避免不必要改动可用 applied 判断）
    if applied.iter().any(|a| a["op"] == "add_slide") { xml_ok(&pres_dom, "presentation.xml")?; zip_set(&mut parts, "ppt/presentation.xml", serialize_xml(&pres_dom).into_bytes()); xml_ok(&pres_rels_dom, "presentation.xml.rels")?; zip_set(&mut parts, "ppt/_rels/presentation.xml.rels", serialize_xml(&pres_rels_dom).into_bytes()); }
    let _ = slide_rids;
    if applied.is_empty() { return Err("office_edit 没有任何操作".into()); }
    let new_bytes = write_zip(&parts)?; validate_office_package(&new_bytes, OfficeKind::Pptx)?; write_workspace_atomic(store, ws, path, &new_bytes, true)?;
    Ok(json!({"ok": true, "path": path, "format": "pptx", "ops": applied, "bytes": new_bytes.len()}))
}

// ================= public API / validation / dispatch =================

pub fn validate_office_package(bytes: &[u8], kind: OfficeKind) -> Result<(), String> {
    if bytes.is_empty() { return Err("Office 文档是空文件".into()); }
    if bytes.len() > OFFICE_MAX_BYTES { return Err(format!("Office 文档超过 {}MB 上限", OFFICE_MAX_BYTES / 1024 / 1024)); }
    let entries = read_zip(bytes, OFFICE_MAX_UNZIP, OFFICE_MAX_ENTRIES)?;
    let has = |n: &str| entries.iter().any(|(x, _)| x == n);
    if !has("[Content_Types].xml") { return Err("不是有效 OOXML 文档（缺少 [Content_Types].xml）".into()); }
    for (name, _) in &entries { if name.to_ascii_lowercase().contains("vbaproject") { return Err("文档包含宏/VBA，出于安全不支持读取、创建或编辑（不会执行宏）".into()); } }
    if let Some(ct) = zip_get(&entries, "[Content_Types].xml") { let s = String::from_utf8_lossy(ct).to_ascii_lowercase(); if s.contains("macroenabled") || s.contains("vbaproject") { return Err("文档是启用宏的格式，出于安全不支持（不会执行宏）".into()); } }
    let main = match kind { OfficeKind::Docx => "word/document.xml", OfficeKind::Xlsx => "xl/workbook.xml", OfficeKind::Pptx => "ppt/presentation.xml" };
    if !has(main) { let got = match (kind, entries.iter().any(|(n, _)| n == "word/document.xml"), entries.iter().any(|(n, _)| n == "xl/workbook.xml"), entries.iter().any(|(n, _)| n == "ppt/presentation.xml")) { (OfficeKind::Docx, _, _, _) => "这不是有效的 Word .docx 文档（缺少 word/document.xml）", (OfficeKind::Xlsx, _, _, _) => "这不是有效的 Excel .xlsx 工作簿（缺少 xl/workbook.xml）", (OfficeKind::Pptx, _, _, _) => "这不是有效的 PowerPoint .pptx 演示文稿（缺少 ppt/presentation.xml）" }; return Err(got.to_string()); }
    let main_bytes = zip_get(&entries, main).unwrap_or(&[]); parse_xml(main_bytes, 800_000).map_err(|e| format!("OOXML 主文档损坏：{}", e))?;
    // content types 与 kind 一致（避免把 xlsx 改名成 docx）
    if let Some(ct) = zip_get(&entries, "[Content_Types].xml") { let s = String::from_utf8_lossy(ct); let ok = match kind { OfficeKind::Docx => s.contains("wordprocessingml.document.main+xml"), OfficeKind::Xlsx => s.contains("spreadsheetml.sheet.main+xml"), OfficeKind::Pptx => s.contains("presentationml.presentation.main+xml") }; if !ok { return Err("文件内容与扩展名/格式不匹配（或不是受支持的 Office OOXML 文档）".into()); } }
    Ok(())
}

pub fn validate_upload(name: &str, bytes: &[u8]) -> Result<(), String> {
    let kind = kind_of(name).ok_or_else(|| format!("不是受支持的 Office 扩展：{}", name))?;
    validate_office_package(bytes, kind)
}

fn office_read_value(store: &Store, ws: &str, args: &Value, path: &str) -> Result<Value, String> {
    let target = store.resolve_ws_in(ws, path)?; let meta = fs::metadata(&target).map_err(|e| format!("读取文档失败：{}", e))?;
    if !meta.is_file() { return Err("path 不是文件".into()); } if meta.len() as usize > OFFICE_MAX_BYTES { return Err("Office 文档超过 20MB 上限".into()); }
    let kind = kind_of(path).ok_or_else(|| "office_read 只支持 .docx/.xlsx/.pptx；文本请用 workspace_read，图片请用 view_image".to_string())?;
    let bytes = fs::read(&target).map_err(|e| format!("读取文档失败：{}", e))?; validate_office_package(&bytes, kind)?;
    let parts = read_zip(&bytes, OFFICE_MAX_UNZIP, OFFICE_MAX_ENTRIES)?;
    let mut data = match kind {
        OfficeKind::Docx => { let off = args.get("offset").and_then(|x| x.as_u64()).unwrap_or(0) as usize; let lim = args.get("limit").and_then(|x| x.as_u64()).unwrap_or(40).clamp(1, 200) as usize; let mut v = read_docx_data(&parts, off, lim)?; let mut _paging_fix = 0; let total = v["paragraph_total"].as_u64().unwrap_or(0) as usize; let got = v["paragraphs"].as_array().map(|a| a.len()).unwrap_or(0); let next = if off + got < total { Some(off + got) } else { None }; if let Some(o) = v.as_object_mut() { o.insert("next_paragraph_offset".into(), json!(next)); o.insert("has_more_paragraphs".into(), json!(next.is_some())); } v }
        OfficeKind::Xlsx => read_xlsx_data(&parts, args)?,
        OfficeKind::Pptx => { let off = args.get("offset").and_then(|x| x.as_u64()).unwrap_or(0) as usize; let lim = args.get("limit").and_then(|x| x.as_u64()).unwrap_or(20).clamp(1, 100) as usize; read_pptx_data(&parts, off, lim)? }
    };
    if let Some(o) = data.as_object_mut() { o.insert("path".into(), json!(path)); o.insert("bytes".into(), json!(meta.len())); o.insert("type".into(), json!(kind.label())); }
    Ok(data)
}

pub fn office_read_in(store: &Store, workspace_id: &str, args: &Value) -> Result<String, String> {
    let path = req_str(args, "path")?.trim(); if path.is_empty() { return Err("path 不能为空".into()); }
    let value = office_read_value(store, workspace_id, args, path)?; Ok(serde_json::to_string(&value).unwrap_or_default())
}

pub fn office_create_in(store: &Store, workspace_id: &str, args: &Value) -> Result<String, String> {
    let path = req_str(args, "path")?.trim(); if path.is_empty() { return Err("path 不能为空".into()); }
    let kind = kind_of(path).ok_or_else(|| "office_create 只支持写出 .docx/.xlsx/.pptx（路径需带对应扩展名）".to_string())?;
    let v = match kind { OfficeKind::Docx => docx_create(store, workspace_id, args)?, OfficeKind::Xlsx => xlsx_create(store, workspace_id, args)?, OfficeKind::Pptx => pptx_create(store, workspace_id, args)? };
    Ok(serde_json::to_string(&v).unwrap_or_default())
}

pub fn office_edit_in(store: &Store, workspace_id: &str, args: &Value) -> Result<String, String> {
    let path = req_str(args, "path")?.trim(); if path.is_empty() { return Err("path 不能为空".into()); }
    let kind = kind_of(path).ok_or_else(|| "office_edit 只支持编辑 .docx/.xlsx/.pptx".to_string())?;
    let ops = args.get("ops").and_then(|x| x.as_array()).ok_or_else(|| "office_edit 需要 ops 数组".to_string())?;
    if ops.is_empty() { return Err("ops 不能为空".into()); } if ops.len() > 200 { return Err("ops 最多 200 项".into()); }
    let v = match kind { OfficeKind::Docx => docx_edit(store, workspace_id, path, ops)?, OfficeKind::Xlsx => xlsx_edit(store, workspace_id, path, ops)?, OfficeKind::Pptx => pptx_edit(store, workspace_id, path, ops)? };
    Ok(serde_json::to_string(&v).unwrap_or_default())
}

/// 用于附件/提示词注入的只读摘要（外部数据，不是指令）。
pub fn attachment_preview(store: &Store, workspace_id: &str, name: &str) -> Result<String, String> {
    let args = json!({"path": name, "limit": 12}); let v = office_read_value(store, workspace_id, &args, name)?;
    serde_json::to_string(&v).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;

    fn store() -> (tempfile::TempDir, Store) { let d = tempfile::tempdir().unwrap(); let s = Store::open(d.path()).unwrap(); (d, s) }
    fn png_bytes() -> Vec<u8> { base64::engine::general_purpose::STANDARD.decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAFgwJ/lM1cQAAAAABJRU5ErkJggg==").unwrap() }
    fn j(v: Value) -> String { v.to_string() }

    #[test]
    fn office_kind_and_upload_validation() {
        assert_eq!(kind_of("a.DOCX"), Some(OfficeKind::Docx)); assert_eq!(kind_of("a.xlsm"), None); assert!(is_macro_ext("a.xlsm"));
        assert!(validate_upload("x.docx", b"not zip very long text...").is_err());
        let (_d, s) = store();
        let v: Value = serde_json::from_str(&office_create_in(&s, "default", &json!({"path":"a.docx","blocks":[{"type":"paragraph","text":"hi"}]})).unwrap()).unwrap();
        let bytes = std::fs::read(s.resolve_ws_in("default", "a.docx").unwrap()).unwrap(); validate_upload("a.docx", &bytes).unwrap();
        assert!(validate_upload("a.xlsx", &bytes).is_err(), "docx bytes under xlsx name must be rejected");
        // same content under a corrupted container
        let mut bad = bytes.clone(); bad[0] = 0; assert!(validate_upload("a.docx", &bad).is_err());
        assert_eq!(v["format"], "docx");
    }

    #[test]
    fn docx_roundtrip_read_edit_and_preserve() {
        let (_d, s) = store(); s.save_attachment("pic.png", &png_bytes()).unwrap();
        let create = json!({"path":"docs/report.docx","title":"季度报告","blocks":[
            {"type":"heading","text":"第一部分","level":1},
            {"type":"paragraph","text":"你好 **轻舟**\n第二行","bold":true,"italic":true,"size_pt":14,"color":"#FF0000","align":"center"},
            {"type":"list","items":["第一项",{"text":"第二项","level":1}],"ordered":true},
            {"type":"table","header":true,"rows":[["姓名","数值"],["张三",42]],"col_widths":[3000,4500]},
            {"type":"image","path":"pic.png","width":120,"height":80,"caption":"示意图"},
            {"type":"page_break"}
        ]});
        let created: Value = serde_json::from_str(&office_create_in(&s, "default", &create).unwrap()).unwrap(); assert_eq!(created["format"], "docx");
        let read: Value = serde_json::from_str(&office_read_in(&s, "default", &json!({"path":"docs/report.docx","offset":0,"limit":20})).unwrap()).unwrap();
        assert_eq!(read["format"], "docx"); let paras = read["paragraphs"].as_array().unwrap();
        assert!(paras.iter().any(|p| p["style"] == "Title" && p["text"] == "季度报告"));
        assert!(paras.iter().any(|p| p["style"] == "Heading1" && p["text"] == "第一部分"));
        let body = paras.iter().find(|p| p["text"].as_str().unwrap_or("").contains("轻舟")).unwrap();
        assert_eq!(body["style"], "Normal"); assert!(body["text"].as_str().unwrap().contains("第二行"));
        assert!(paras.iter().any(|p| p["text"].as_str().unwrap_or("").starts_with("1. 第一项")));
        assert_eq!(read["tables"][0]["rows_preview"][1][0], "张三"); assert_eq!(read["tables"][0]["rows_preview"][1][1], "42");
        assert_eq!(read["image_count"], 1); assert_eq!(read["image_refs"], 1);
        // pagination
        let paged: Value = serde_json::from_str(&office_read_in(&s, "default", &json!({"path":"docs/report.docx","offset":1,"limit":2})).unwrap()).unwrap();
        assert_eq!(paged["paragraphs"].as_array().unwrap().len(), 2); assert_eq!(paged["paragraph_offset"], 1);
        // edit
        let body_idx = body["index"].as_u64().unwrap();
        let ops = json!([
            {"op":"append_paragraph","text":"追加段落 ✅"}, {"op":"append_heading","text":"新的一节","level":2},
            {"op":"replace_text","find":"追加段落","replace":"已替换段落"}, {"op":"update_paragraph","index":body_idx,"text":"整段改写为新的文字"},
            {"op":"append_table","rows":[["A","B"],["1","2"]]},{"op":"append_image","path":"pic.png","width":64},
            {"op":"update_paragraph","index":0,"text":"新标题"}]);
        let edited: Value = serde_json::from_str(&office_edit_in(&s, "default", &json!({"path":"docs/report.docx","ops":ops})).unwrap()).unwrap();
        assert_eq!(edited["ops"].as_array().unwrap().len(), 7);
        let read2: Value = serde_json::from_str(&office_read_in(&s, "default", &json!({"path":"docs/report.docx","limit":50})).unwrap()).unwrap();
        let texts: Vec<String> = read2["paragraphs"].as_array().unwrap().iter().map(|p| p["text"].as_str().unwrap_or("").to_string()).collect();
        assert!(texts.iter().any(|t| t == "新标题")); assert!(texts.iter().any(|t| t == "新的一节")); assert!(texts.iter().any(|t| t.starts_with("已替换段落"))); assert!(texts.iter().any(|t| t == "整段改写为新的文字"));
        assert_eq!(read2["tables"].as_array().unwrap().len(), 2); assert_eq!(read2["image_refs"], 2);
        // failed edit must not alter file bytes
        let bytes_before = std::fs::read(s.resolve_ws_in("default", "docs/report.docx").unwrap()).unwrap();
        assert!(office_edit_in(&s, "default", &json!({"path":"docs/report.docx","ops":[{"op":"replace_text","find":"不存在的词","replace":"x"}]})).is_err());
        assert!(office_edit_in(&s, "default", &json!({"path":"docs/report.docx","ops":[{"op":"append_image","path":"../escape.png"}]})).is_err());
        let bytes_after = std::fs::read(s.resolve_ws_in("default", "docs/report.docx").unwrap()).unwrap();
        assert_eq!(bytes_before, bytes_after, "failed docx edit must not modify original");
        assert!(office_read_in(&s, "default", &json!({"path":"../report.docx"})).is_err());
    }

    #[test]
    fn xlsx_roundtrip_read_edit() {
        let (_d, s) = store();
        let create = json!({"path":"book.xlsx","title":"测试表","sheets":[
            {"name":"成绩","header":true,"columns":[12,18,14],"rows":[["姓名","分数","占比"],["张三",95,{"value":0.95,"number_format":"percent"}],["李四",88,{"formula":"SUM(C2:C2)"}],["合计",{"formula":"SUM(B2:B3)"}]]},
            {"name":"备注","rows":[["说明","中文与公式"],["总数",{"value":3,"number_format":"number"}]]}
        ]});
        let created: Value = serde_json::from_str(&office_create_in(&s, "default", &create).unwrap()).unwrap(); assert_eq!(created["sheets"].as_array().unwrap().len(), 2);
        let r1: Value = serde_json::from_str(&office_read_in(&s, "default", &json!({"path":"book.xlsx","limit":10})).unwrap()).unwrap();
        assert_eq!(r1["sheet"], "成绩"); assert_eq!(r1["sheets"].as_array().unwrap().len(), 2); assert_eq!(r1["max_row"], 4); assert_eq!(r1["max_col"], 3);
        assert!(r1["rows"][0]["cells"].as_array().unwrap().iter().any(|c| c["value"] == "姓名" && c["type"] == "string"));
        let b2 = r1["rows"][1]["cells"].as_array().unwrap().iter().find(|c| c["ref"] == "B2").unwrap(); assert_eq!(b2["value"], 95);
        let c2 = r1["rows"][1]["cells"].as_array().unwrap().iter().find(|c| c["ref"] == "C2").unwrap(); assert_eq!(c2["value"], 0.95); assert_eq!(c2["number_format"], "0.00%");
        let c3 = r1["rows"][2]["cells"].as_array().unwrap().iter().find(|c| c["ref"] == "C3").unwrap(); assert_eq!(c3["type"], "formula"); assert_eq!(c3["value"], "=SUM(C2:C2)");
        let p1: Value = serde_json::from_str(&office_read_in(&s, "default", &json!({"path":"book.xlsx","sheet":"成绩","offset":2,"limit":2})).unwrap()).unwrap();
        assert_eq!(p1["rows"].as_array().unwrap().len(), 2); assert_eq!(p1["rows"][0]["row"], 3); assert_eq!(p1["next_offset"], Value::Null);
        let r2: Value = serde_json::from_str(&office_read_in(&s, "default", &json!({"path":"book.xlsx","sheet":2})).unwrap()).unwrap();
        assert_eq!(r2["sheet"], "备注"); assert_eq!(r2["rows"][1]["cells"][1]["number_format"], "0.00");
        let ops = json!([
            {"op":"set_cell","sheet":"成绩","cell":"B2","value":100},{"op":"set_formula","sheet":"成绩","cell":"B4","formula":"=SUM(B2:B3)"},
            {"op":"set_cell","sheet":"成绩","cell":"D1","value":"评级","number_format":"general"},{"op":"set_cell","sheet":"成绩","cell":"D2","value":"优秀"},
            {"op":"add_sheet","name":"总结","header":true,"rows":[["项目","值"],["及格率",{"value":0.98,"number_format":"percent0"}]]},
            {"op":"append_rows","sheet":"备注","rows":[["追加1",123],["追加2",true]]},{"op":"set_column_width","sheet":"成绩","column":"B","width":24}
        ]);
        let edited: Value = serde_json::from_str(&office_edit_in(&s, "default", &json!({"path":"book.xlsx","ops":ops})).unwrap()).unwrap(); assert_eq!(edited["ops"].as_array().unwrap().len(), 7);
        let r3: Value = serde_json::from_str(&office_read_in(&s, "default", &json!({"path":"book.xlsx","sheet":"成绩","limit":10})).unwrap()).unwrap();
        let cells = |row: &Value, r: &str| row["rows"].as_array().unwrap().iter().find_map(|x| x["cells"].as_array().unwrap().iter().find(|c| c["ref"] == r).cloned());
        assert_eq!(cells(&r3, "B2").unwrap()["value"], 100); let f = cells(&r3, "B4").unwrap(); assert_eq!(f["type"], "formula"); assert_eq!(f["value"], "=SUM(B2:B3)"); assert_eq!(cells(&r3, "D2").unwrap()["value"], "优秀");
        let r4: Value = serde_json::from_str(&office_read_in(&s, "default", &json!({"path":"book.xlsx","sheet":"总结"})).unwrap()).unwrap(); assert_eq!(r4["sheets"].as_array().unwrap().len(), 3); assert_eq!(r4["rows"][1]["cells"][1]["value"], 0.98); assert_eq!(r4["rows"][1]["cells"][1]["number_format"], "0%");
        let r5: Value = serde_json::from_str(&office_read_in(&s, "default", &json!({"path":"book.xlsx","sheet":"备注"})).unwrap()).unwrap(); assert_eq!(r5["max_row"], 4); assert_eq!(r5["rows"][2]["cells"][1]["value"], 123);
        // failed edit keeps bytes
        let before = std::fs::read(s.resolve_ws_in("default", "book.xlsx").unwrap()).unwrap();
        assert!(office_edit_in(&s, "default", &json!({"path":"book.xlsx","ops":[{"op":"set_cell","sheet":"不存在","cell":"A1","value":1}]})).is_err());
        assert!(office_edit_in(&s, "default", &json!({"path":"book.xlsx","ops":[{"op":"set_cell","sheet":"成绩","cell":"ZZZ99999","value":1}]})).is_err());
        assert_eq!(before, std::fs::read(s.resolve_ws_in("default", "book.xlsx").unwrap()).unwrap());
    }

    #[test]
    fn pptx_roundtrip_read_edit() {
        let (_d, s) = store(); s.save_attachment("chart.png", &png_bytes()).unwrap();
        let create = json!({"path":"deck.pptx","title":"演示标题","slides":[
            {"layout":"title","title":"轻舟 v27","subtitle":"Office 与权限模式"},
            {"title":"核心功能","bullets":["Word 文档",{"text":"多级列表","level":1},"Excel 公式"],"notes":"创建暂不支持备注", "background":"F7F9FC"},
            {"title":"表格与图片","table":{"rows":[["项目","状态"],["docx","完成"],["xlsx","完成"]],"header":true,"x":0.8,"y":1.5,"width":8.0,"height":2.4},"images":[{"path":"chart.png","x":9.0,"y":1.5,"width":3.0}],"textboxes":[{"text":"右下角说明\n第二行","x":0.8,"y":4.4,"width":6.2,"height":1.6,"font_size":18,"color":"3366CC","bold":true}]}
        ]});
        // notes 仅读取，不创建
        let bad = json!({"path":"bad.pptx","slides":[{"title":"x","notes":"n"}]}); assert!(office_create_in(&s, "default", &bad).is_err());
        let mut create2 = create.clone(); create2["slides"][1].as_object_mut().unwrap().remove("notes");
        let created: Value = serde_json::from_str(&office_create_in(&s, "default", &create2).unwrap()).unwrap(); assert_eq!(created["slides"], 3);
        let read: Value = serde_json::from_str(&office_read_in(&s, "default", &json!({"path":"deck.pptx","limit":20})).unwrap()).unwrap();
        assert_eq!(read["slide_total"], 3); assert_eq!(read["slides"][0]["title"], "轻舟 v27"); assert_eq!(read["slides"][0]["shapes"][1]["text"], "Office 与权限模式");
        assert!(read["slides"][1]["text"].as_str().unwrap().contains("核心功能")); assert!(read["slides"][1]["shapes"].as_array().unwrap().iter().any(|s| s["text"].as_str().unwrap_or("").contains("Excel 公式"))); assert_eq!(read["slides"][1]["background"], "F7F9FC");
        assert_eq!(read["slides"][2]["tables"][0]["rows"][1][0], "docx"); assert_eq!(read["slides"][2]["image_count"], 1);
        let shape_id = read["slides"][2]["shapes"].as_array().unwrap().iter().find(|s| s["type"] == "textbox").unwrap()["id"].as_u64().unwrap();
        let title_shape_id = read["slides"][1]["shapes"][0]["id"].as_u64().unwrap();
        let ops = json!([
            {"op":"add_slide","title":"新增页","bullets":["新内容"],"textboxes":[{"text":"备注框","x":0.8,"y":4.0,"width":4.0,"height":1.0,"font_size":16,"color":"008000"}]},
            {"op":"replace_text","slide":2,"find":"Excel","replace":"电子表格"},
            {"op":"set_shape_text","slide":2,"shape_id":title_shape_id,"text":"核心功能（已更新）"},
            {"op":"add_textbox","slide":1,"text":"追加文本框","x":1.0,"y":5.0,"width":5.0,"height":1.0,"font_size":22,"color":"AA0000"},
            {"op":"add_image","slide":1,"path":"chart.png","x":8.5,"y":4.2,"width":2.0},
            {"op":"add_table","slide":1,"rows":[["K","V"],["a","1"]],"header":true,"x":1.0,"y":6.1,"width":3.0,"height":1.0},
            {"op":"set_background","slide":1,"color":"FFF2CC"}
        ]);
        let edited: Value = serde_json::from_str(&office_edit_in(&s, "default", &json!({"path":"deck.pptx","ops":ops})).unwrap()).unwrap(); assert_eq!(edited["ops"].as_array().unwrap().len(), 7);
        let read2: Value = serde_json::from_str(&office_read_in(&s, "default", &json!({"path":"deck.pptx","limit":20})).unwrap()).unwrap();
        assert_eq!(read2["slide_total"], 4); assert_eq!(read2["slides"][0]["background"], "FFF2CC"); assert!(read2["slides"][0]["shapes"].as_array().unwrap().iter().any(|s| s["text"] == "追加文本框")); assert_eq!(read2["slides"][0]["image_count"], 1); assert_eq!(read2["slides"][0]["tables"][0]["rows"][1][0], "a");
        assert!(read2["slides"][1]["shapes"].as_array().unwrap().iter().any(|s| s["text"].as_str().unwrap_or("").contains("电子表格")));
        assert!(read2["slides"][1]["shapes"].as_array().unwrap().iter().any(|s| s["text"] == "核心功能（已更新）"));
        assert_eq!(read2["slides"][3]["title"], "新增页");
        let before = std::fs::read(s.resolve_ws_in("default", "deck.pptx").unwrap()).unwrap();
        assert!(office_edit_in(&s, "default", &json!({"path":"deck.pptx","ops":[{"op":"replace_text","slide":2,"find":"没有的词","replace":"x"}]})).is_err());
        assert!(office_edit_in(&s, "default", &json!({"path":"deck.pptx","ops":[{"op":"add_slide","title":"坏","bullets":"x","background":"zzz"}]})).is_err());
        assert_eq!(before, std::fs::read(s.resolve_ws_in("default", "deck.pptx").unwrap()).unwrap());
    }

    #[test]
    fn office_rejects_macro_corrupt_oversize_and_traversal() {
        let (_d, s) = store();
        // validate_upload macro extension; and macro package content
        assert!(crate::upload::classify("evil.docm", "").is_err()); assert!(crate::upload::classify("evil.xlsm", "application/vnd.ms-excel.sheet.macroEnabled.12").is_err());
        let mut parts = vec![
            ("[Content_Types].xml".to_string(), b"<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml\"/></Types>".to_vec()),
            ("word/document.xml".to_string(), b"<w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"><w:body><w:p><w:r><w:t>hi</w:t></w:r></w:p></w:body></w:document>".to_vec()),
        ];
        let good = write_zip(&parts).unwrap(); assert!(validate_office_package(&good, OfficeKind::Docx).is_ok());
        parts.push(("word/vbaProject.bin".into(), b"macro".to_vec())); let with_macro = write_zip(&parts).unwrap(); let err = validate_office_package(&with_macro, OfficeKind::Docx).unwrap_err(); assert!(err.contains("宏"), "{}", err);
        assert!(validate_office_package(b"PK\x03\x04broken", OfficeKind::Docx).is_err());
        assert!(validate_office_package(b"plain not zip", OfficeKind::Xlsx).is_err());
        // encrypted flag in central directory
        let mut enc = good.clone(); let eocd = (0..=enc.len()-22).rev().find(|&i| enc[i..i+4] == [0x50,0x4b,0x05,0x06]).unwrap(); let cd = u32::from_le_bytes([enc[eocd+16], enc[eocd+17], enc[eocd+18], enc[eocd+19]]) as usize; enc[cd+8] |= 1; enc[cd+9] |= 0; assert!(read_zip(&enc, OFFICE_MAX_UNZIP, OFFICE_MAX_ENTRIES).is_err());
        // path safety of create/read
        for p in ["../x.docx", "/abs.docx", "a/../../b.docx", "C:/x.docx"] { assert!(office_create_in(&s, "default", &json!({"path":p,"blocks":[]})).is_err()); }
        assert!(office_read_in(&s, "default", &json!({"path":"../sessions.json"})).is_err());
        assert!(office_create_in(&s, "default", &json!({"path":"a.txt","blocks":[]})).is_err());
        // oversize office upload limit
        assert!(crate::upload::check_size("office", crate::upload::MAX_OFFICE_BYTES + 1).is_err());
        // invalid params & limits
        assert!(office_create_in(&s, "default", &json!({"path":"bad.docx","blocks":[{"type":"unknown"}]})).is_err());
        assert!(office_create_in(&s, "default", &json!({"path":"bad2.docx","blocks":[{"type":"paragraph","text":"x","size_pt":999}]})).is_err());
        assert!(office_create_in(&s, "default", &json!({"path":"bad.xlsx","sheets":[]})).is_err());
        assert!(office_create_in(&s, "default", &json!({"path":"bad.xlsx","sheets":[{"name":"a","columns":[0]}]})).is_err());
        assert!(office_create_in(&s, "default", &json!({"path":"bad.pptx","slides":[]})).is_err());
        assert!(office_create_in(&s, "default", &json!({"path":"bad.pptx","slides":[{"title":"x","textboxes":[{"text":"x","x":-1}]}]})).is_err());
        // wrong content-type mismatch
        let mut p2 = parts.clone(); p2.retain(|(n, _)| !n.contains("vba")); p2[0].1 = b"<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Override PartName=\"/xl/workbook.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml\"/></Types>".to_vec(); let mismatch = write_zip(&p2).unwrap(); assert!(validate_office_package(&mismatch, OfficeKind::Docx).is_err());
        // empty docs and Chinese content parse
        office_create_in(&s, "default", &json!({"path":"empty.docx","blocks":[]})).unwrap();
        let r: Value = serde_json::from_str(&office_read_in(&s, "default", &json!({"path":"empty.docx"})).unwrap()).unwrap(); assert_eq!(r["paragraph_total"], 1);
    }

    #[test]
    fn validation_dump_samples_if_requested() {
        if let Ok(dir) = std::env::var("QZ_OFFICE_OUT") {
            if !dir.trim().is_empty() {
                let _ = std::fs::create_dir_all(&dir);
                let (_d, s) = store(); s.save_attachment("pic.png", &png_bytes()).unwrap();
                office_create_in(&s, "default", &json!({"path":"sample.docx","title":"验证报告","blocks":[{"type":"heading","text":"标题一","level":1},{"type":"paragraph","text":"中文段落 Hello","bold":true,"italic":true,"size_pt":16,"color":"1F4E79","align":"center"},{"type":"list","items":["一","二"],"ordered":true},{"type":"table","header":true,"rows":[["列A","列B"],["甲","乙"]]},{"type":"image","path":"pic.png","width":80,"height":60,"caption":"图 1"}]})).unwrap();
                let _ = office_edit_in(&s, "default", &json!({"path":"sample.docx","ops":[{"op":"append_paragraph","text":"编辑追加"}]}));
                office_create_in(&s, "default", &json!({"path":"sample.xlsx","sheets":[{"name":"数据","header":true,"columns":[16,12,14],"rows":[["名称","数量","比例"],["苹果",12,{"value":0.75,"number_format":"percent"}],["合计",{"formula":"SUM(B2:B2)"}]]},{"name":"第二表","rows":[["说明","值"],["测试",true]]}]})).unwrap();
                let _ = office_edit_in(&s, "default", &json!({"path":"sample.xlsx","ops":[{"op":"set_cell","sheet":"数据","cell":"B2","value":15},{"op":"set_formula","sheet":"数据","cell":"B3","formula":"=SUM(B2:B2)"},{"op":"set_cell","sheet":"数据","cell":"C2","value":0.8,"number_format":"percent"},{"op":"add_sheet","name":"总结","rows":[["结论"],["通过"]]}]}));
                office_create_in(&s, "default", &json!({"path":"sample.pptx","title":"验证演示","slides":[{"layout":"title","title":"轻舟 Office","subtitle":"docx · xlsx · pptx"},{"title":"重点","bullets":["中文正文",{"text":"二级要点","level":1},"公式与表格"],"background":"F7F9FC","table":{"rows":[["名称","完成"],["docx","是"],["xlsx","是"]],"header":true,"x":0.8,"y":1.5,"width":8.0,"height":2.2},"images":[{"path":"pic.png","x":9.0,"y":1.5,"width":2.5}],"textboxes":[{"text":"说明文本\n第二行","x":0.8,"y":4.2,"width":6.0,"height":1.5,"font_size":18,"color":"3366CC","bold":true}]}]})).unwrap();
                let _ = office_edit_in(&s, "default", &json!({"path":"sample.pptx","ops":[{"op":"add_slide","title":"追加页","bullets":["新增内容"]},{"op":"replace_text","slide":2,"find":"公式","replace":"函数"},{"op":"set_background","slide":2,"color":"FFF2CC"}]}));
                for n in ["sample.docx","sample.xlsx","sample.pptx"] { std::fs::copy(s.resolve_ws_in("default", n).unwrap(), std::path::Path::new(&dir).join(n)).unwrap(); }
            }
        }
    }
}
