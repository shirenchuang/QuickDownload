use super::{check_cancel, Edit};
use std::{
    fs::File,
    io::{self, BufReader, BufWriter, Read, Write},
    path::Path,
};
use tokio::sync::watch;

// RFC 3533 page framing, RFC 7845 OpusTags, and the Xiph Vorbis comment header.
const HEADER: usize = 27;
const MAX_SEGMENTS: usize = 255;
const MAX_PAGE_DATA: usize = MAX_SEGMENTS * 255;
const MAX_COMMENT_BYTES: usize = 120 * 1024 * 1024;
const CONTINUED: u8 = 1;
const BEGIN: u8 = 2;
const END: u8 = 4;
const INVALID: &str = "无法读取完整的 Ogg 页或标签头。";

#[derive(Clone, Copy)]
pub(super) enum Codec {
    Opus,
    Vorbis,
}

impl Codec {
    pub(super) fn from_name(name: Option<&str>) -> Option<Self> {
        match name {
            Some("opus") => Some(Self::Opus),
            Some("vorbis") => Some(Self::Vorbis),
            _ => None,
        }
    }

    fn identification(self) -> &'static [u8] {
        match self {
            Self::Opus => b"OpusHead",
            Self::Vorbis => b"\x01vorbis",
        }
    }

    fn comment(self) -> &'static [u8] {
        match self {
            Self::Opus => b"OpusTags",
            Self::Vorbis => b"\x03vorbis",
        }
    }
}

const CRC_TABLE: [u32; 256] = {
    let mut table = [0; 256];
    let mut entry = 0;
    while entry < 256 {
        let mut remainder = (entry as u32) << 24;
        let mut bit = 0;
        while bit < 8 {
            let high = remainder >> 31;
            remainder = (remainder << 1) ^ (0x04c11db7 * high);
            bit += 1;
        }
        table[entry] = remainder;
        entry += 1;
    }
    table
};

fn checksum(page: &[u8]) -> u32 {
    page.iter().fold(0, |crc, &byte| {
        (crc << 8) ^ CRC_TABLE[((crc >> 24) as u8 ^ byte) as usize]
    })
}

fn read_u32(bytes: &[u8]) -> u32 {
    u32::from_le_bytes(bytes.try_into().expect("four-byte Ogg field"))
}

fn store_checksum(page: &mut [u8]) {
    page[22..26].fill(0);
    let crc = checksum(page);
    page[22..26].copy_from_slice(&crc.to_le_bytes());
}

struct Page(Vec<u8>);

impl Page {
    fn read(&mut self, source: &mut impl Read) -> Result<bool, String> {
        self.0.resize(HEADER, 0);
        match source.read_exact(&mut self.0[..1]) {
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(false),
            result => result.map_err(|_| INVALID)?,
        }
        source.read_exact(&mut self.0[1..]).map_err(|_| INVALID)?;
        if &self.0[..5] != b"OggS\0" || self.flags() & !(CONTINUED | BEGIN | END) != 0 {
            return Err(INVALID.into());
        }
        let end_laces = HEADER + self.0[26] as usize;
        self.0.resize(end_laces, 0);
        source
            .read_exact(&mut self.0[HEADER..])
            .map_err(|_| INVALID)?;
        let data_size: usize = self.laces().iter().map(|&lace| lace as usize).sum();
        self.0.resize(end_laces + data_size, 0);
        source
            .read_exact(&mut self.0[end_laces..])
            .map_err(|_| INVALID)?;
        if self.flags() & BEGIN != 0
            && self.data().starts_with(b"fishead\0")
            && self
                .data()
                .get(8..10)
                .is_none_or(|major| u16::from_le_bytes([major[0], major[1]]) >= 4)
        {
            return Err("这个 Ogg 文件含有 Skeleton 4 定位信息，无法安全更新标签副本。".into());
        }
        Ok(true)
    }

    fn laces(&self) -> &[u8] {
        &self.0[HEADER..HEADER + self.0[26] as usize]
    }

    fn data(&self) -> &[u8] {
        &self.0[HEADER + self.0[26] as usize..]
    }

    fn flags(&self) -> u8 {
        self.0[5]
    }

    fn serial(&self) -> u32 {
        read_u32(&self.0[14..18])
    }

    fn number(&self) -> u32 {
        read_u32(&self.0[18..22])
    }

    fn verify(&mut self) -> Result<(), String> {
        let expected = read_u32(&self.0[22..26]);
        store_checksum(&mut self.0);
        if expected != read_u32(&self.0[22..26]) {
            return Err("Ogg 页校验失败，无法保存完整的副本。".into());
        }
        Ok(())
    }
}

fn emit(
    out: &mut impl Write,
    flags: u8,
    granule: u64,
    serial: u32,
    number: u32,
    laces: &[u8],
    data: &[u8],
) -> Result<(), String> {
    let mut bytes = Vec::with_capacity(HEADER + laces.len() + data.len());
    bytes.extend(b"OggS\0");
    bytes.push(flags);
    bytes.extend(granule.to_le_bytes());
    bytes.extend(serial.to_le_bytes());
    bytes.extend(number.to_le_bytes());
    bytes.extend([0; 4]);
    bytes.push(laces.len() as u8);
    bytes.extend(laces);
    bytes.extend(data);
    store_checksum(&mut bytes);
    out.write_all(&bytes).map_err(write_error)
}

fn write_error(error: io::Error) -> String {
    format!("无法写入 Ogg 标签副本。{error}")
}

fn parse_vector<'a>(remaining: &mut &'a [u8]) -> Option<&'a [u8]> {
    let (length, data) = remaining.split_at_checked(4)?;
    let (item, rest) = data.split_at_checked(read_u32(length) as usize)?;
    *remaining = rest;
    Some(item)
}

fn patched_comment(codec: Codec, packet: &[u8], edits: &[Edit]) -> Result<Vec<u8>, String> {
    let prefix = codec.comment();
    let mut remaining = packet.strip_prefix(prefix).ok_or(INVALID)?;
    let vendor = parse_vector(&mut remaining).ok_or(INVALID)?;
    let (count, rest) = remaining.split_at_checked(4).ok_or(INVALID)?;
    let count = read_u32(count);
    remaining = rest;
    if count as usize > remaining.len() / 4 {
        return Err(INVALID.into());
    }
    let mut result = Vec::with_capacity(packet.len());
    result.extend(prefix);
    result.extend((vendor.len() as u32).to_le_bytes());
    result.extend(vendor);
    let count_offset = result.len();
    result.extend([0; 4]);
    let mut kept = 0u32;
    for _ in 0..count {
        let entry = parse_vector(&mut remaining).ok_or(INVALID)?;
        let key = entry.split(|&byte| byte == b'=').next().unwrap_or_default();
        if !edits.iter().any(|edit| {
            key.eq_ignore_ascii_case(edit.key.as_bytes())
                || edit
                    .alias()
                    .is_some_and(|alias| key.eq_ignore_ascii_case(alias.as_bytes()))
        }) {
            result.extend((entry.len() as u32).to_le_bytes());
            result.extend(entry);
            kept += 1;
        }
    }
    if matches!(codec, Codec::Vorbis) && remaining.first().is_none_or(|byte| byte & 1 == 0) {
        return Err(INVALID.into());
    }
    for edit in edits.iter().filter(|edit| !edit.value.is_empty()) {
        let key = match edit.key {
            "track" => "TRACKNUMBER".to_owned(),
            "album_artist" => "ALBUMARTIST".to_owned(),
            key => key.to_ascii_uppercase(),
        };
        let comment = format!("{key}={}", edit.value);
        result.extend((comment.len() as u32).to_le_bytes());
        result.extend(comment.as_bytes());
        kept += 1;
    }
    result[count_offset..count_offset + 4].copy_from_slice(&kept.to_le_bytes());
    // Vorbis framing bits and any optional Opus padding or binary suffix stay intact.
    result.extend(remaining);
    if result.len() > MAX_COMMENT_BYTES {
        return Err("Ogg 标签头超过 120 MiB。".into());
    }
    Ok(result)
}

fn emit_comment(
    out: &mut impl Write,
    serial: u32,
    mut number: u32,
    mut data: &[u8],
    end: u8,
) -> Result<u32, String> {
    let mut flags = 0;
    while let Some((page, rest)) = data.split_at_checked(MAX_PAGE_DATA) {
        emit(
            out,
            flags,
            u64::MAX,
            serial,
            number,
            &[255; MAX_SEGMENTS],
            page,
        )?;
        data = rest;
        number = number.wrapping_add(1);
        flags = CONTINUED;
    }
    let mut laces = vec![255; data.len() / 255];
    laces.push((data.len() % 255) as u8);
    emit(out, flags | end, 0, serial, number, &laces, data)?;
    Ok(number.wrapping_add(1))
}

fn rewrite(
    source: &mut impl Read,
    out: &mut impl Write,
    codec: Codec,
    edits: &[Edit],
    cancel: &watch::Receiver<bool>,
) -> Result<(), String> {
    let mut page = Page(Vec::with_capacity(HEADER + MAX_SEGMENTS + MAX_PAGE_DATA));
    let (serial, first_number) = loop {
        check_cancel(cancel)?;
        if !page.read(source)? {
            return Err("找不到可编辑的 Opus 或 Vorbis 标签流。".into());
        }
        if page.flags() & BEGIN != 0 && page.data().starts_with(codec.identification()) {
            if page.flags() != BEGIN
                || page.laces().iter().filter(|&&lace| lace < 255).count() != 1
                || page.laces().last() == Some(&255)
            {
                return Err(INVALID.into());
            }
            page.verify()?;
            out.write_all(&page.0).map_err(write_error)?;
            break (page.serial(), page.number().wrapping_add(1));
        }
        out.write_all(&page.0).map_err(write_error)?;
    };

    let mut packet = Vec::new();
    let mut expected_number = first_number;
    let (offset, mut target_open) = loop {
        check_cancel(cancel)?;
        if !page.read(source)? {
            return Err(INVALID.into());
        }
        if page.serial() != serial {
            out.write_all(&page.0).map_err(write_error)?;
            continue;
        }
        let continuing = page.flags() & CONTINUED != 0;
        let comment_started = !packet.is_empty();
        if page.flags() & BEGIN != 0
            || continuing != comment_started
            || page.number() != expected_number
            || page.laces().is_empty()
        {
            return Err(INVALID.into());
        }
        expected_number = expected_number.wrapping_add(1);
        page.verify()?;
        let end = page.laces().iter().position(|&lace| lace < 255);
        let used = end.map_or(page.laces().len(), |index| index + 1);
        let bytes: usize = page.laces()[..used].iter().map(|&lace| lace as usize).sum();
        if packet.len() + bytes > MAX_COMMENT_BYTES {
            return Err("Ogg 标签头超过 120 MiB。".into());
        }
        packet.extend(&page.data()[..bytes]);
        let eos = page.flags() & END;
        if end.is_none() {
            if eos != 0 {
                return Err(INVALID.into());
            }
            continue;
        }
        let remaining = &page.laces()[used..];
        let comment = patched_comment(codec, &packet, edits)?;
        let mut next = emit_comment(
            out,
            serial,
            first_number,
            &comment,
            if remaining.is_empty() { eos } else { 0 },
        )?;
        if !remaining.is_empty() {
            // The Vorbis setup packet can share the last comment page. Copy the
            // entire remainder, retaining the granule of its last completed packet.
            let granule = if remaining.iter().any(|&lace| lace < 255) {
                u64::from_le_bytes(page.0[6..14].try_into().expect("Ogg granule"))
            } else {
                u64::MAX
            };
            emit(
                out,
                eos,
                granule,
                serial,
                next,
                remaining,
                &page.data()[bytes..],
            )?;
            next = next.wrapping_add(1);
        }
        break (next.wrapping_sub(expected_number), eos == 0);
    };

    loop {
        check_cancel(cancel)?;
        if !page.read(source)? {
            break;
        }
        if target_open && page.serial() == serial {
            let begins_stream = page.flags() & BEGIN != 0;
            target_open = !begins_stream && page.flags() & END == 0;
            if !begins_stream && offset != 0 {
                page.verify()?;
                let number = page.number().wrapping_add(offset);
                page.0[18..22].copy_from_slice(&number.to_le_bytes());
                store_checksum(&mut page.0);
            }
        }
        out.write_all(&page.0).map_err(write_error)?;
    }
    Ok(())
}

pub(super) fn copy(
    source: &Path,
    draft: &Path,
    codec: Codec,
    edits: &[Edit],
    cancel: &watch::Receiver<bool>,
) -> Result<(), String> {
    let mut source = BufReader::new(File::open(source).map_err(|_| "无法读取本地 Ogg 成品。")?);
    let mut out = BufWriter::new(File::create(draft).map_err(write_error)?);
    rewrite(&mut source, &mut out, codec, edits, cancel)?;
    out.flush().map_err(write_error)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn comment(codec: Codec, entries: &[&[u8]], suffix: &[u8]) -> Vec<u8> {
        let mut packet = codec.comment().to_vec();
        packet.extend(6u32.to_le_bytes());
        packet.extend(b"Vendor");
        packet.extend((entries.len() as u32).to_le_bytes());
        for entry in entries {
            packet.extend((entry.len() as u32).to_le_bytes());
            packet.extend(*entry);
        }
        packet.extend(suffix);
        packet
    }

    #[test]
    fn grows_comment_across_pages_and_copies_setup_data_and_other_streams() {
        let codec = Codec::Vorbis;
        let mut large = b"METADATA_BLOCK_PICTURE=".to_vec();
        large.resize(64_600, b'X');
        let old = comment(
            codec,
            &[b"ARTIST=Original", b"Artist=Second", &large, b"OTHER=keep"],
            &[1],
        );
        let changed = format!("TITLE={}", "新".repeat(160));
        let edits = [
            Edit {
                key: "artist",
                value: String::new(),
            },
            Edit {
                key: "title",
                value: "新".repeat(160),
            },
        ];
        let expected = comment(codec, &[&large, b"OTHER=keep", changed.as_bytes()], &[1]);
        assert!(old.len() < MAX_PAGE_DATA && expected.len() > MAX_PAGE_DATA);
        let mut laces = vec![255; old.len() / 255];
        laces.push((old.len() % 255) as u8);
        let setup = b"\x05vorbis";
        laces.push(setup.len() as u8);
        let mut header_and_setup = old;
        header_and_setup.extend(setup);
        let mut source = Vec::new();
        let identify = codec.identification();
        emit(
            &mut source,
            BEGIN,
            0,
            7,
            0,
            &[identify.len() as u8],
            identify,
        )
        .unwrap();
        let mut foreign = Vec::new();
        emit(&mut foreign, BEGIN | END, 11, 99, 0, &[3], b"ext").unwrap();
        source.extend(&foreign);
        emit(&mut source, 0, 0, 7, 1, &laces, &header_and_setup).unwrap();
        emit(&mut source, END, 4_800, 7, 2, &[3], b"PCM").unwrap();
        let (_sender, receiver) = watch::channel(false);
        let mut result = Vec::new();
        rewrite(
            &mut source.as_slice(),
            &mut result,
            codec,
            &edits,
            &receiver,
        )
        .unwrap();

        let mut bytes = result.as_slice();
        let mut page = Page(Vec::new());
        let mut packets = Vec::new();
        let mut headers = Vec::new();
        while page.read(&mut bytes).unwrap() {
            page.verify().unwrap();
            if page.serial() == 7 {
                headers.push((
                    page.number(),
                    page.flags(),
                    u64::from_le_bytes(page.0[6..14].try_into().unwrap()),
                ));
                packets.push(page.data().to_owned());
            } else {
                assert_eq!(page.0, foreign);
            }
        }
        assert_eq!(
            headers,
            [
                (0, BEGIN, 0),
                (1, 0, u64::MAX),
                (2, CONTINUED, 0),
                (3, 0, 0),
                (4, END, 4_800)
            ]
        );
        assert_eq!(
            [packets[1].as_slice(), packets[2].as_slice()].concat(),
            expected
        );
        assert_eq!(packets[3], setup);
        assert_eq!(packets[4], b"PCM");
    }

    #[test]
    fn preserves_opus_suffix_and_rejects_invalid_comment_lengths() {
        let codec = Codec::Opus;
        let edits = [Edit {
            key: "track",
            value: "16".into(),
        }];
        let tail = [1, 0, 255, 23];
        let mut source = comment(codec, &[b"track=3", b"TRACKNUMBER=03", b"META=keep"], &tail);
        let expected = comment(codec, &[b"META=keep", b"TRACKNUMBER=16"], &tail);
        assert_eq!(patched_comment(codec, &source, &edits).unwrap(), expected);
        source[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(patched_comment(codec, &source, &edits).is_err());
        assert!(
            patched_comment(Codec::Vorbis, &comment(Codec::Vorbis, &[], &[0]), &edits).is_err()
        );
    }
}
