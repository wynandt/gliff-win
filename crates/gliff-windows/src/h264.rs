//! Just enough H.264 to report what a stream signals: Annex B NAL
//! splitting and the SPS header fields (ITU-T H.264 §7.3.2.1.1), and to
//! tell a decoder that a stream never reorders (§E.1.1).

/// The highest `level_idc` the OpenH264 decoder accepts (5.2). Above it,
/// every unit fails with dsNoParamSets (libx264's level 6.0 clips).
pub const OPENH264_MAX_LEVEL_IDC: u8 = 52;

/// SPS fields `gwin-verify stream` reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpsInfo {
    pub profile_idc: u8,
    pub constraint_flags: u8,
    pub level_idc: u8,
    /// Display size after cropping.
    pub width: u32,
    pub height: u32,
}

impl SpsInfo {
    /// "High", "Baseline", ... or "profile N".
    pub fn profile_name(&self) -> String {
        let constrained = self.constraint_flags & 0x40 != 0;
        match (self.profile_idc, constrained) {
            (66, true) => "Constrained Baseline".to_owned(),
            (66, false) => "Baseline".to_owned(),
            (77, _) => "Main".to_owned(),
            (88, _) => "Extended".to_owned(),
            (100, _) => "High".to_owned(),
            (110, _) => "High 10".to_owned(),
            (122, _) => "High 4:2:2".to_owned(),
            (244, _) => "High 4:4:4".to_owned(),
            (other, _) => format!("profile {other}"),
        }
    }

    /// "5.2" for 52; level 1b (11 with constraint_set3 in Baseline/Main)
    /// reads "1b".
    pub fn level_name(&self) -> String {
        let one_b = self.level_idc == 11
            && matches!(self.profile_idc, 66 | 77 | 88)
            && self.constraint_flags & 0x10 != 0;
        if one_b {
            "1b".to_owned()
        } else {
            format!("{}.{}", self.level_idc / 10, self.level_idc % 10)
        }
    }

    /// Whether the OpenH264 decoder takes this stream.
    pub fn decoder_accepts(&self) -> LevelVerdict {
        if self.level_idc <= OPENH264_MAX_LEVEL_IDC {
            LevelVerdict::Accepted
        } else {
            LevelVerdict::Rejected
        }
    }
}

/// See [`SpsInfo::decoder_accepts`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LevelVerdict {
    Accepted,
    Rejected,
}

/// Why an SPS could not be read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SpsError {
    #[error("SPS ends early")]
    Truncated,
    #[error("SPS field out of range: {0}")]
    Invalid(&'static str),
}

/// Returns the smallest index `pos >= from` where `au[pos..pos + 3] == [0, 0, 1]`.
fn find_start_code(au: &[u8], from: usize) -> Option<usize> {
    let len = au.len();
    if from + 3 > len {
        return None;
    }
    let mut scan = from + 2;
    let (chunks, _) = au[scan..].as_chunks::<32>();
    for chunk in chunks {
        let prev = &au[scan - 1..scan + 31];
        let mut hit = false;
        for i in 0..32 {
            hit |= (chunk[i] == 1) & (prev[i] == 0);
        }
        if hit {
            for i in 0..32 {
                if chunk[i] == 1 && prev[i] == 0 && au[scan + i - 2] == 0 {
                    return Some(scan + i - 2);
                }
            }
        }
        scan += 32;
    }
    while scan < len {
        if au[scan] == 1 && au[scan - 1] == 0 && au[scan - 2] == 0 {
            return Some(scan - 2);
        }
        scan += 1;
    }
    None
}

fn trim_trailing_zeros(au: &[u8], payload: usize, mut end: usize) -> &[u8] {
    while end > payload && au[end - 1] == 0 {
        end -= 1;
    }
    &au[payload..end]
}

/// The NAL units of an Annex B access unit, without start codes.
pub fn nal_units(au: &[u8]) -> Vec<&[u8]> {
    let mut units = Vec::new();
    let Some(mut pos) = find_start_code(au, 0) else {
        return units;
    };
    loop {
        let payload = pos + 3;
        match find_start_code(au, payload) {
            Some(next) => {
                units.push(trim_trailing_zeros(au, payload, next));
                pos = next;
            }
            None => {
                units.push(trim_trailing_zeros(au, payload, au.len()));
                break;
            }
        }
    }
    units
}

/// Fast zero-allocation check for whether an Annex B access unit contains
/// any SPS NAL unit (type 7).
pub fn has_sps(au: &[u8]) -> bool {
    let mut i = 0;
    while let Some(pos) = find_start_code(au, i) {
        let payload = pos + 3;
        if payload >= au.len() {
            return false;
        }
        if au[payload] & 0x1f == 7 {
            return true;
        }
        i = payload;
    }
    false
}

/// The first SPS in an access unit, parsed; `None` when it has no SPS.
pub fn find_sps(au: &[u8]) -> Option<Result<SpsInfo, SpsError>> {
    let mut i = 0;
    while let Some(pos) = find_start_code(au, i) {
        let payload = pos + 3;
        if payload >= au.len() {
            return None;
        }
        if au[payload] & 0x1f == 7 {
            let end = find_start_code(au, payload).unwrap_or(au.len());
            return Some(parse_sps(trim_trailing_zeros(au, payload, end)));
        }
        i = payload;
    }
    None
}

/// Parses an SPS NAL unit (header byte included).
pub fn parse_sps(nal: &[u8]) -> Result<SpsInfo, SpsError> {
    let rbsp = unescape(nal.get(1..).ok_or(SpsError::Truncated)?);
    parse_sps_rbsp(&rbsp).map(|sps| sps.info)
}

/// The access unit with VUI bitstream restrictions (no reordering, a
/// decoded picture buffer of `max_num_ref_frames`) added to every SPS that
/// has no VUI; `None` when no SPS needed it.
///
/// Without them, a decoder must assume a POC type 0 stream may reorder,
/// and the Windows decoder then holds pictures until its whole picture
/// buffer is full. An SPS that has a VUI is left alone.
pub fn without_reorder_delay(au: &[u8]) -> Option<Vec<u8>> {
    let first = find_start_code(au, 0)?;
    let mut out: Option<Vec<u8>> = None;
    let mut copied_until = first;
    let mut pos = first;
    loop {
        let payload = pos + 3;
        let next = find_start_code(au, payload);
        let raw_end = next.unwrap_or(au.len());
        if payload < raw_end
            && au[payload] & 0x1f == 7
            && let Some(new_sps) = restrict_sps(trim_trailing_zeros(au, payload, raw_end))
        {
            let buf = out.get_or_insert_with(|| Vec::with_capacity(au.len() + 16));
            let mut prefix_end = pos;
            while prefix_end > copied_until && au[prefix_end - 1] == 0 {
                prefix_end -= 1;
            }
            buf.extend_from_slice(&au[copied_until..prefix_end]);
            buf.extend_from_slice(&[0, 0, 0, 1]);
            buf.extend_from_slice(&new_sps);
            copied_until = raw_end;
        }
        match next {
            Some(next_pos) => pos = next_pos,
            None => break,
        }
    }
    let mut buf = out?;
    buf.extend_from_slice(&au[copied_until..]);
    Some(buf)
}

/// One SPS NAL with a VUI that holds only the bitstream restrictions;
/// `None` for any other NAL, an SPS that already has a VUI, or one that
/// does not parse.
fn restrict_sps(nal: &[u8]) -> Option<Vec<u8>> {
    if nal.first()? & 0x1f != 7 {
        return None;
    }
    let rbsp = unescape(&nal[1..]);
    let sps = parse_sps_rbsp(&rbsp).ok()?;
    if sps.vui_parameters_present_flag {
        return None;
    }
    let vui = VuiParameters::bitstream_restriction_only(BitstreamRestriction::no_reorder(
        sps.max_num_ref_frames,
    ));
    let mut w = BitWriter::default();
    w.copy_bits(&rbsp, sps.vui_parameters_present_flag_bit);
    let vui_parameters_present_flag = true;
    w.bit(vui_parameters_present_flag);
    vui.write_to(&mut w);
    let mut out = vec![nal[0]];
    out.extend(escape(&w.finish_rbsp()));
    Some(out)
}

/// `vui_parameters()` syntax elements (ITU-T H.264 §E.1.1) for a VUI that
/// carries only `bitstream_restriction`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct VuiParameters {
    aspect_ratio_info_present_flag: bool,
    overscan_info_present_flag: bool,
    video_signal_type_present_flag: bool,
    chroma_loc_info_present_flag: bool,
    timing_info_present_flag: bool,
    nal_hrd_parameters_present_flag: bool,
    vcl_hrd_parameters_present_flag: bool,
    pic_struct_present_flag: bool,
    bitstream_restriction: Option<BitstreamRestriction>,
}

/// `bitstream_restriction` syntax elements inside `vui_parameters()`
/// (ITU-T H.264 §E.1.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct BitstreamRestriction {
    motion_vectors_over_pic_boundaries_flag: bool,
    max_bytes_per_pic_denom: u32,
    max_bits_per_mb_denom: u32,
    log2_max_mv_length_horizontal: u32,
    log2_max_mv_length_vertical: u32,
    max_num_reorder_frames: u32,
    max_dec_frame_buffering: u32,
}

impl BitstreamRestriction {
    /// ITU-T H.264 §E.2.1 defaults with `max_num_reorder_frames = 0` and
    /// `max_dec_frame_buffering = max_num_ref_frames.max(1)`.
    fn no_reorder(max_num_ref_frames: u32) -> Self {
        Self {
            motion_vectors_over_pic_boundaries_flag: true,
            max_bytes_per_pic_denom: 2,
            max_bits_per_mb_denom: 1,
            log2_max_mv_length_horizontal: 16,
            log2_max_mv_length_vertical: 16,
            max_num_reorder_frames: 0,
            max_dec_frame_buffering: max_num_ref_frames.max(1),
        }
    }

    fn write_to(&self, w: &mut BitWriter) {
        w.bit(self.motion_vectors_over_pic_boundaries_flag);
        w.ue(self.max_bytes_per_pic_denom);
        w.ue(self.max_bits_per_mb_denom);
        w.ue(self.log2_max_mv_length_horizontal);
        w.ue(self.log2_max_mv_length_vertical);
        w.ue(self.max_num_reorder_frames);
        w.ue(self.max_dec_frame_buffering);
    }
}

impl VuiParameters {
    /// A VUI with every optional block before `bitstream_restriction` absent.
    fn bitstream_restriction_only(bitstream_restriction: BitstreamRestriction) -> Self {
        Self {
            aspect_ratio_info_present_flag: false,
            overscan_info_present_flag: false,
            video_signal_type_present_flag: false,
            chroma_loc_info_present_flag: false,
            timing_info_present_flag: false,
            nal_hrd_parameters_present_flag: false,
            vcl_hrd_parameters_present_flag: false,
            pic_struct_present_flag: false,
            bitstream_restriction: Some(bitstream_restriction),
        }
    }

    fn write_to(&self, w: &mut BitWriter) {
        assert!(
            !self.aspect_ratio_info_present_flag
                && !self.overscan_info_present_flag
                && !self.video_signal_type_present_flag
                && !self.chroma_loc_info_present_flag
                && !self.timing_info_present_flag
                && !self.nal_hrd_parameters_present_flag
                && !self.vcl_hrd_parameters_present_flag
                && !self.pic_struct_present_flag,
            "VuiParameters::write_to only encodes absent preceding VUI flags"
        );
        w.bit(self.aspect_ratio_info_present_flag);
        w.bit(self.overscan_info_present_flag);
        w.bit(self.video_signal_type_present_flag);
        w.bit(self.chroma_loc_info_present_flag);
        w.bit(self.timing_info_present_flag);
        w.bit(self.nal_hrd_parameters_present_flag);
        w.bit(self.vcl_hrd_parameters_present_flag);
        w.bit(self.pic_struct_present_flag);
        match &self.bitstream_restriction {
            Some(restriction) => {
                let bitstream_restriction_flag = true;
                w.bit(bitstream_restriction_flag);
                restriction.write_to(w);
            }
            None => {
                let bitstream_restriction_flag = false;
                w.bit(bitstream_restriction_flag);
            }
        }
    }
}

/// What [`restrict_sps`] needs beyond [`SpsInfo`].
struct ParsedSps {
    info: SpsInfo,
    max_num_ref_frames: u32,
    vui_parameters_present_flag: bool,
    /// The bit offset of `vui_parameters_present_flag` in the RBSP.
    vui_parameters_present_flag_bit: usize,
}

fn parse_sps_rbsp(rbsp: &[u8]) -> Result<ParsedSps, SpsError> {
    let mut r = BitReader::new(rbsp);
    let profile_idc = r.bits(8)? as u8;
    let constraint_flags = r.bits(8)? as u8;
    let level_idc = r.bits(8)? as u8;
    let _sps_id = r.ue()?;
    let mut chroma_format_idc = 1;
    if matches!(
        profile_idc,
        100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135
    ) {
        chroma_format_idc = r.ue()?;
        if chroma_format_idc > 3 {
            return Err(SpsError::Invalid("chroma_format_idc"));
        }
        if chroma_format_idc == 3 {
            let _separate_colour_plane = r.bits(1)?;
        }
        let _bit_depth_luma = r.ue()?;
        let _bit_depth_chroma = r.ue()?;
        let _qpprime_y_zero_bypass = r.bits(1)?;
        if r.bits(1)? == 1 {
            let lists = if chroma_format_idc == 3 { 12 } else { 8 };
            for i in 0..lists {
                if r.bits(1)? == 1 {
                    skip_scaling_list(&mut r, if i < 6 { 16 } else { 64 })?;
                }
            }
        }
    }
    let _log2_max_frame_num = r.ue()?;
    match r.ue()? {
        0 => {
            let _log2_max_poc_lsb = r.ue()?;
        }
        1 => {
            let _delta_always_zero = r.bits(1)?;
            let _offset_non_ref = r.se()?;
            let _offset_top_bottom = r.se()?;
            let cycle = r.ue()?;
            if cycle > 255 {
                return Err(SpsError::Invalid("num_ref_frames_in_pic_order_cnt_cycle"));
            }
            for _ in 0..cycle {
                let _offset = r.se()?;
            }
        }
        2 => {}
        _ => return Err(SpsError::Invalid("pic_order_cnt_type")),
    }
    let max_num_ref_frames = r.ue()?;
    let _gaps_allowed = r.bits(1)?;
    let width_mbs = r.ue()? + 1;
    let height_map_units = r.ue()? + 1;
    let frame_mbs_only = r.bits(1)?;
    if frame_mbs_only == 0 {
        let _mb_adaptive = r.bits(1)?;
    }
    let _direct_8x8 = r.bits(1)?;
    let (mut left, mut right, mut top, mut bottom) = (0, 0, 0, 0);
    if r.bits(1)? == 1 {
        left = r.ue()?;
        right = r.ue()?;
        top = r.ue()?;
        bottom = r.ue()?;
    }
    let (sub_w, sub_h) = match chroma_format_idc {
        1 => (2, 2),
        2 => (2, 1),
        _ => (1, 1),
    };
    let field = 2 - frame_mbs_only;
    let (crop_x, crop_y) = match chroma_format_idc {
        0 => (1, field),
        _ => (sub_w, sub_h * field),
    };
    let coded_w = width_mbs * 16;
    let coded_h = height_map_units * 16 * field;
    let crop_w = (left + right) * crop_x;
    let crop_h = (top + bottom) * crop_y;
    if crop_w >= coded_w || crop_h >= coded_h {
        return Err(SpsError::Invalid("frame cropping"));
    }
    let vui_parameters_present_flag_bit = r.pos;
    let vui_parameters_present_flag = r.bits(1)? == 1;
    Ok(ParsedSps {
        info: SpsInfo {
            profile_idc,
            constraint_flags,
            level_idc,
            width: coded_w - crop_w,
            height: coded_h - crop_h,
        },
        max_num_ref_frames,
        vui_parameters_present_flag,
        vui_parameters_present_flag_bit,
    })
}

/// Rewrites the `level_idc` of every SPS in an Annex B unit in place, for
/// fault injection. Returns how many it changed.
pub fn set_level_idc(au: &mut [u8], level_idc: u8) -> usize {
    let mut changed = 0;
    let mut i = 0;
    while i + 3 < au.len() {
        let start = au[i] == 0 && au[i + 1] == 0 && au[i + 2] == 1;
        if start && au[i + 3] & 0x1f == 7 && i + 6 < au.len() {
            au[i + 6] = level_idc;
            changed += 1;
        }
        i += 1;
    }
    changed
}

/// Drops emulation-prevention bytes (00 00 03 -> 00 00).
fn unescape(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut zeros = 0;
    for &b in data {
        if zeros >= 2 && b == 3 {
            zeros = 0;
            continue;
        }
        zeros = if b == 0 { zeros + 1 } else { 0 };
        out.push(b);
    }
    out
}

/// Adds emulation-prevention bytes (00 00 0x with x <= 3 -> 00 00 03 0x).
fn escape(rbsp: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(rbsp.len() + rbsp.len() / 64 + 1);
    let mut zeros = 0;
    for &b in rbsp {
        if zeros >= 2 && b <= 3 {
            out.push(3);
            zeros = 0;
        }
        zeros = if b == 0 { zeros + 1 } else { 0 };
        out.push(b);
    }
    out
}

fn skip_scaling_list(r: &mut BitReader<'_>, size: usize) -> Result<(), SpsError> {
    let (mut last, mut next) = (8i64, 8i64);
    for _ in 0..size {
        if next != 0 {
            let delta = i64::from(r.se()?);
            next = (last + delta + 256).rem_euclid(256);
        }
        if next != 0 {
            last = next;
        }
    }
    Ok(())
}

struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn bit(&mut self) -> Result<u32, SpsError> {
        let byte = self.data.get(self.pos / 8).ok_or(SpsError::Truncated)?;
        let bit = (byte >> (7 - self.pos % 8)) & 1;
        self.pos += 1;
        Ok(u32::from(bit))
    }

    fn bits(&mut self, n: u32) -> Result<u32, SpsError> {
        let mut v = 0;
        for _ in 0..n {
            v = (v << 1) | self.bit()?;
        }
        Ok(v)
    }

    /// Unsigned exp-Golomb, up to 31 leading zeros.
    fn ue(&mut self) -> Result<u32, SpsError> {
        let mut zeros = 0;
        while self.bit()? == 0 {
            zeros += 1;
            if zeros > 31 {
                return Err(SpsError::Invalid("exp-Golomb code"));
            }
        }
        let rest = self.bits(zeros)?;
        Ok(((1u64 << zeros) - 1 + u64::from(rest)) as u32)
    }

    fn se(&mut self) -> Result<i32, SpsError> {
        let k = i64::from(self.ue()?);
        let v = if k % 2 == 1 { (k + 1) / 2 } else { -(k / 2) };
        Ok(v as i32)
    }
}

#[derive(Default)]
struct BitWriter {
    bytes: Vec<u8>,
    bits: usize,
}

impl BitWriter {
    fn bit(&mut self, one: bool) {
        if self.bits.is_multiple_of(8) {
            self.bytes.push(0);
        }
        if one {
            let last = self.bytes.len() - 1;
            self.bytes[last] |= 0x80 >> (self.bits % 8);
        }
        self.bits += 1;
    }

    fn copy_bits(&mut self, rbsp: &[u8], bit_count: usize) {
        for i in 0..bit_count {
            self.bit((rbsp[i / 8] >> (7 - i % 8)) & 1 == 1);
        }
    }

    /// Unsigned exp-Golomb.
    fn ue(&mut self, v: u32) {
        let code = u64::from(v) + 1;
        let len = 64 - code.leading_zeros();
        for _ in 1..len {
            self.bit(false);
        }
        for i in (0..len).rev() {
            self.bit(code >> i & 1 == 1);
        }
    }

    /// Appends `rbsp_trailing_bits()` (ITU-T H.264 §7.3.2.11) and returns
    /// the RBSP bytes.
    fn finish_rbsp(mut self) -> Vec<u8> {
        let rbsp_stop_one_bit = true;
        self.bit(rbsp_stop_one_bit);
        while !self.bits.is_multiple_of(8) {
            let rbsp_alignment_zero_bit = false;
            self.bit(rbsp_alignment_zero_bit);
        }
        self.bytes
    }
}

#[cfg(test)]
mod tests;
