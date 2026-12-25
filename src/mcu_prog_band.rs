//! Progressive decoding with the output leaving one MCU row (band) at a time,
//! without the whole-image coefficient planes.
//!
//! Pass one runs the usual scan loop over buffers that keep only what a later
//! scan's parse depends on: each block's map of nonzero coefficients, and its
//! DC coefficient (10 bytes a block, against 136). It reports every error the
//! whole-plane decode would, before any row is output, and records each scan's
//! starting state: bit reader, input position, restart counter, parameters and
//! the Huffman tables it uses.
//!
//! Pass two decodes the entropy data again, band by band: for each scan it
//! resumes from where that scan's previous band stopped, decodes the scan's
//! block rows in the band, and keeps its state for the next band. The band's
//! coefficients are then transformed and output by the code the whole-plane
//! path uses for that MCU row.
//!
//! The stream is decoded twice; in exchange the coefficient memory is about a
//! thirteenth of the planes plus one MCU row.

use core::cmp::min;
use core::mem::size_of;
use std::sync::Arc;

use crate::alloc_util::{try_push, try_resize_preserving};
use crate::bitstream::BitStream;
use crate::bytestream::ZByteReaderTrait;
use crate::decoder::{
    EntropyTables, JpegDecoder, MAX_COMPONENTS, McuDecodeOutput, ProgressiveCoefficients,
};
use crate::errors::DecodeErrors;
use crate::huffman::HuffmanTable;
use crate::mcu::DCT_BLOCK;
use crate::mcu_prog::progressive_coefficient_count;

/// Bytes a block takes in pass one: its nonzero map and its DC coefficient.
const MAP_BYTES: usize = size_of::<u64>() + size_of::<i16>();
/// Bytes a block takes with its coefficients.
const BLOCK_BYTES: usize = DCT_BLOCK * size_of::<i16>() + size_of::<u64>();

/// A scan's decoding state: where its next band starts.
#[derive(Clone)]
pub(crate) struct ScanCursor {
    stream: BitStream,
    position: usize,
    todo: usize,
    restart_interval: usize,
    dc_pred: [i32; MAX_COMPONENTS],
    z_order: [usize; MAX_COMPONENTS],
    num_scans: u8,
    spec_start: u8,
    spec_end: u8,
    succ_high: u8,
    succ_low: u8,
    /// Each component's table slots during the scan.
    dc_slots: [usize; MAX_COMPONENTS],
    ac_slots: [usize; MAX_COMPONENTS],
    /// The scan's tables; slots it does not use are empty.
    tables: EntropyTables,
}

/// The state of a decode in bands.
#[derive(Default)]
pub(crate) struct Bands {
    scans: Vec<ScanCursor>,
    /// One MCU row of coefficients, for pass two.
    row: [ProgressiveCoefficients; MAX_COMPONENTS],
    /// The decoder's state at the end of pass one, put back after pass two.
    end: Option<ScanCursor>,
}

impl Bands {
    /// The band's coefficients of `component`.
    pub(crate) fn row(&self, component: usize) -> &ProgressiveCoefficients {
        &self.row[component]
    }
}

/// What a progressive decode holds of the coefficients, in bytes.
pub(crate) struct CoefficientMemory {
    /// Every coefficient of the image.
    pub(crate) planes: usize,
    /// A decode in bands at its most, for the scans the options allow.
    pub(crate) bands: usize,
}

impl CoefficientMemory {
    /// For a frame of this size whose components have these sampling factors,
    /// in `mcus` MCUs across and down, and at most `max_scans` scans. `None`
    /// when the frame's block grid does not split into MCU rows.
    pub(crate) fn new(
        (width, height): (usize, usize),
        factors: &[(usize, usize)],
        (across, down): (usize, usize),
        max_scans: usize,
    ) -> Option<Self> {
        if factors.is_empty() || down == 0 {
            return None;
        }
        let h_max = factors.iter().map(|factor| factor.0).max()?;
        let v_max = factors.iter().map(|factor| factor.1).max()?;
        let (mut planes, mut bands) = (0_usize, 0_usize);
        for &(h, v) in factors {
            let blocks_wide = across.checked_mul(h)?;
            // A single-component scan's grid stays inside its MCU rows.
            if (width * h).div_ceil(h_max * 8) > blocks_wide
                || (height * v).div_ceil(v_max * 8) > down.checked_mul(v)?
            {
                return None;
            }
            let row = blocks_wide.checked_mul(v)?;
            let all = row.checked_mul(down)?;
            planes = planes.checked_add(all.checked_mul(BLOCK_BYTES)?)?;
            bands = bands
                .checked_add(all.checked_mul(MAP_BYTES)?)?
                .checked_add(row.checked_mul(BLOCK_BYTES)?)?;
        }
        // A cursor and at most four tables a scan; at most `max_scans + 1`
        // scans are read.
        let per_scan = size_of::<ScanCursor>() + 4 * size_of::<HuffmanTable>();
        let scans = max_scans.saturating_add(1);
        Some(Self {
            planes,
            bands: bands.saturating_add(scans.saturating_mul(per_scan)),
        })
    }

    /// Whether a decode in bands takes less, also at its most.
    pub(crate) const fn bands_pay(&self) -> bool {
        self.bands < self.planes
    }
}

impl<T: ZByteReaderTrait> JpegDecoder<T> {
    /// The coefficient memory of a progressive frame of `mcu_width` by
    /// `mcu_height` MCUs, or `None` when the frame's block grid does not
    /// split into MCU rows.
    pub(crate) fn coefficient_memory(
        &self,
        mcu_width: usize,
        mcu_height: usize,
    ) -> Option<CoefficientMemory> {
        let n = self.components.len();
        if n > MAX_COMPONENTS {
            return None;
        }
        let mut factors = [(1, 1); MAX_COMPONENTS];
        // The sampling factors of a single component have no effect.
        if n > 1 {
            for (factor, c) in factors.iter_mut().zip(&self.components) {
                *factor = (c.horizontal_sample, c.vertical_sample);
            }
        }
        CoefficientMemory::new(
            (usize::from(self.info.width), usize::from(self.info.height)),
            &factors[..n],
            (mcu_width, mcu_height),
            self.options.jpeg_get_max_scans(),
        )
    }

    /// Whether a streamed progressive decode takes the band path: truncated
    /// images are refused, so that no error is left for pass two, and pass
    /// one's worst case is below the planes' memory.
    pub(crate) fn wants_bands(&self, mcu_width: usize, mcu_height: usize) -> bool {
        #[cfg(test)]
        if self.band_mode == Some(false) {
            return false;
        }
        if !self.progressive_bands || !self.refuse_truncated {
            return false;
        }
        let Some(memory) = self.coefficient_memory(mcu_width, mcu_height) else {
            return false;
        };
        #[cfg(test)]
        if self.band_mode == Some(true) {
            return true;
        }
        memory.bands_pay()
    }

    /// Whether this decode takes the band path. Everything else takes the
    /// whole-plane path, with the same output.
    pub(crate) fn bands_fit(
        &mut self,
        output: &McuDecodeOutput<'_, '_>,
        mcu_width: usize,
        mcu_height: usize,
    ) -> bool {
        let streamed = matches!(output, McuDecodeOutput::Pixels(sink) if sink.is_streamed());
        if !self.refusing
            || !streamed
            || self.components.len() != self.input_colorspace.num_components()
            || self
                .components
                .iter()
                .any(|c| c.width_stride != mcu_width * c.horizontal_sample * 8)
            || !self.wants_bands(mcu_width, mcu_height)
        {
            return false;
        }
        // Pass two moves the input position back.
        match self.stream.position().map(usize::try_from) {
            Ok(Ok(position)) => self.stream.set_position(position).is_ok(),
            _ => false,
        }
    }

    /// Set `block` up for pass one.
    pub(crate) fn begin_bands(
        &mut self,
        block: &mut [ProgressiveCoefficients; MAX_COMPONENTS],
        mcu_width: usize,
        mcu_height: usize,
    ) -> Result<(), DecodeErrors> {
        const NO_ROOM: &str = "Could not allocate the coefficient map";
        #[cfg(test)]
        {
            self.band_used = true;
        }
        let mut bands = Box::<Bands>::default();
        for (index, component) in self.components.iter().enumerate().take(MAX_COMPONENTS) {
            let (hs, vs) = (component.horizontal_sample, component.vertical_sample);
            let blocks = progressive_coefficient_count(mcu_width, mcu_height, hs, vs)? / DCT_BLOCK;
            block[index] = ProgressiveCoefficients::default();
            let map = &mut block[index];
            map.map_only = true;
            try_resize_preserving(&mut map.values, blocks, 0, NO_ROOM)?;
            try_resize_preserving(&mut map.nonzero, blocks, 0, NO_ROOM)?;

            let row = &mut bands.row[index];
            let blocks = mcu_width * hs * vs;
            try_resize_preserving(&mut row.values, blocks * DCT_BLOCK, 0, NO_ROOM)?;
            try_resize_preserving(&mut row.nonzero, blocks, 0, NO_ROOM)?;
        }
        self.bands = Some(bands);
        Ok(())
    }

    fn scan_cursor(&mut self, stream: &BitStream) -> Result<ScanCursor, DecodeErrors> {
        let position = usize::try_from(self.stream.position()?)
            .map_err(|_| DecodeErrors::FormatStatic("Stream position does not fit in usize"))?;
        let mut cursor = ScanCursor {
            stream: stream.clone(),
            position,
            todo: self.todo,
            restart_interval: self.restart_interval,
            dc_pred: [0; MAX_COMPONENTS],
            z_order: self.z_order,
            num_scans: self.num_scans,
            spec_start: self.spec_start,
            spec_end: self.spec_end,
            succ_high: self.succ_high,
            succ_low: self.succ_low,
            dc_slots: [0; MAX_COMPONENTS],
            ac_slots: [0; MAX_COMPONENTS],
            tables: EntropyTables::default(),
        };
        for (index, component) in self.components.iter().enumerate().take(MAX_COMPONENTS) {
            cursor.dc_pred[index] = component.dc_pred;
            cursor.dc_slots[index] = component.dc_huff_table;
            cursor.ac_slots[index] = component.ac_huff_table;
        }
        Ok(cursor)
    }

    /// Pass one: the state a scan starts with, after its parameters are read
    /// and the entropy decoder is reset for it.
    pub(crate) fn begin_band_scan(
        &mut self,
        stream: &mut BitStream,
    ) -> Result<Option<ScanCursor>, DecodeErrors> {
        if self.bands.is_none() {
            return Ok(None);
        }
        self.reset_prog_params(stream);
        self.scan_cursor(stream).map(Some)
    }

    /// Pass one: a scan was parsed; keep where it started, and its tables.
    pub(crate) fn keep_band_scan(&mut self, mut cursor: ScanCursor) -> Result<(), DecodeErrors> {
        let Some(bands) = &mut self.bands else {
            return Ok(());
        };
        let slot = |tables: &[Option<Arc<HuffmanTable>>; MAX_COMPONENTS], slot: usize| {
            tables.get(slot).cloned().flatten()
        };
        for &component in &cursor.z_order[..usize::from(cursor.num_scans).min(MAX_COMPONENTS)] {
            if component >= MAX_COMPONENTS {
                continue;
            }
            if cursor.spec_start == 0 {
                // As the scan looked it up: a single-component scan wraps the
                // slot outside strict mode.
                let mut at = cursor.dc_slots[component];
                if cursor.num_scans == 1 && !self.options.strict_mode() {
                    at %= MAX_COMPONENTS;
                }
                if at < MAX_COMPONENTS {
                    cursor.tables.dc_huffman[at] = slot(&self.entropy_tables.dc_huffman, at);
                }
            } else {
                let at = cursor.ac_slots[component];
                if at < MAX_COMPONENTS {
                    cursor.tables.ac_huffman[at] = slot(&self.entropy_tables.ac_huffman, at);
                }
            }
        }
        try_push(
            &mut bands.scans,
            cursor,
            "Could not allocate the scan positions",
        )
    }

    /// Between the passes: free what only pass one needs.
    pub(crate) fn begin_band_output(
        &mut self,
        block: &mut [ProgressiveCoefficients; MAX_COMPONENTS],
    ) -> Result<(), DecodeErrors> {
        if self.bands.is_none() {
            return Ok(());
        }
        let smoothing = self.progressive_smoothing_enabled();
        for map in block.iter_mut() {
            map.nonzero = Vec::new();
            if !smoothing {
                map.values = Vec::new();
            }
        }
        let mut end = self.scan_cursor(&BitStream::new())?;
        end.tables = self.entropy_tables.clone();
        if let Some(bands) = &mut self.bands {
            bands.end = Some(end);
        }
        Ok(())
    }

    /// Pass two: decode every scan's part of MCU row `row`.
    pub(crate) fn decode_band(
        &mut self,
        bands: &mut Bands,
        row: usize,
    ) -> Result<(), DecodeErrors> {
        for (component, band) in self.components.iter().zip(&mut bands.row) {
            band.values.fill(0);
            band.nonzero.fill(0);
            band.first = row * component.vertical_sample * (component.width_stride / 8);
        }
        for cursor in &mut bands.scans {
            let component = cursor.z_order[0];
            let single = cursor.num_scans == 1;
            // A component the output does not use is only decoded where its
            // scan is shared.
            if single && !self.components.get(component).is_some_and(|c| c.needed) {
                continue;
            }
            let rows = if single {
                let v = self.components[component].vertical_sample;
                let (_, end) = self.get_non_interleaved_dimensions(component);
                row * v..min((row + 1) * v, end)
            } else {
                row..min(row + 1, self.mcu_y)
            };
            if rows.is_empty() {
                continue;
            }
            self.enter_scan(cursor)?;
            let stream = &mut cursor.stream;
            let buffer = &mut bands.row;
            match (single, cursor.spec_start == 0, cursor.succ_high == 0) {
                (true, true, true) => {
                    self.parse_dc_first_non_interleaved(stream, buffer, component, rows, 0, false)
                }
                (true, true, false) => {
                    self.parse_dc_refine_non_interleaved(stream, buffer, component, rows)
                }
                (true, false, true) => {
                    self.parse_ac_first_non_interleaved(stream, buffer, component, rows)
                }
                (true, false, false) => {
                    self.parse_ac_refine_non_interleaved(stream, buffer, component, rows)
                }
                (false, _, true) => self.parse_dc_first_interleaved(stream, buffer, rows, 0, false),
                (false, _, false) => self.parse_dc_refine_interleaved(stream, buffer, rows),
            }?;
            self.leave_scan(cursor)?;
        }
        Ok(())
    }

    /// Pass two is over: put pass one's end state back.
    pub(crate) fn end_bands(&mut self, bands: Box<Bands>) -> Result<(), DecodeErrors> {
        if let Some(mut end) = bands.end {
            self.enter_scan(&mut end)?;
            core::mem::swap(&mut self.entropy_tables, &mut end.tables);
        }
        Ok(())
    }

    /// Make `cursor` the decoder's current scan. Its tables are swapped in
    /// and stay the cursor's to take back.
    fn enter_scan(&mut self, cursor: &mut ScanCursor) -> Result<(), DecodeErrors> {
        self.stream.set_position(cursor.position)?;
        self.todo = cursor.todo;
        self.restart_interval = cursor.restart_interval;
        self.z_order = cursor.z_order;
        self.num_scans = cursor.num_scans;
        self.spec_start = cursor.spec_start;
        self.spec_end = cursor.spec_end;
        self.succ_high = cursor.succ_high;
        self.succ_low = cursor.succ_low;
        for (index, component) in self.components.iter_mut().enumerate().take(MAX_COMPONENTS) {
            component.dc_pred = cursor.dc_pred[index];
            component.dc_huff_table = cursor.dc_slots[index];
            component.ac_huff_table = cursor.ac_slots[index];
        }
        core::mem::swap(&mut self.entropy_tables, &mut cursor.tables);
        Ok(())
    }

    fn leave_scan(&mut self, cursor: &mut ScanCursor) -> Result<(), DecodeErrors> {
        core::mem::swap(&mut self.entropy_tables, &mut cursor.tables);
        cursor.position = usize::try_from(self.stream.position()?)
            .map_err(|_| DecodeErrors::FormatStatic("Stream position does not fit in usize"))?;
        cursor.todo = self.todo;
        for (component, pred) in self.components.iter().zip(&mut cursor.dc_pred) {
            *pred = component.dc_pred;
        }
        Ok(())
    }
}
