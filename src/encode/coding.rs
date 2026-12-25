//! From levels to the scans of a file.

use std::{convert::Infallible, ops::Range};

use super::{
    Block, EncodeError, EncodeOptions, Scans,
    bits::{AC, Counter, Sink, TABLES, Writer},
    entropy::{self, Coder, Scan},
    huffman::{Codes, Counts, Table},
    markers,
    masks::{Base, Vectors},
    output::{Length, Output, PART, Room, pass},
    parallel,
    scans::{self, Candidate, Found, Make},
    store::{self, Packed, Plane, Shape, Sparse},
    tables::{STANDARD_HUFFMAN, Standard},
    tally::{self, Tally},
};

/// Blocks of a scan that follow one another.
#[derive(Clone, Copy)]
pub(super) enum Blocks<'a> {
    /// Those of a scan of one component.
    Alone(&'a [Block]),
    /// A row of units, by component.
    Units(&'a [(Shape, &'a [Block])]),
    /// The next of a component, as they are held.
    Held(Packed<'a>),
    /// The row of units of this number, as it is held.
    HeldUnits(&'a [Plane], usize),
}

/// Codes the next blocks of a scan.
pub(super) fn code<S: Sink>(scan: &Scan, blocks: Blocks<'_>, coder: &mut Coder, sink: &mut S) {
    /// Compiled for each kind by itself, as what each keeps in registers is very
    /// different.
    #[inline(never)]
    fn of<const KIND: u8, S: Sink>(
        scan: &Scan,
        blocks: Blocks<'_>,
        coder: &mut Coder,
        sink: &mut S,
    ) {
        #[cfg(target_arch = "x86_64")]
        if KIND != entropy::DC_ALONE
            && let Some(vectors) = super::kernels::Avx512::get()
        {
            #[target_feature(
                enable = "avx2,bmi1,bmi2,lzcnt,popcnt,avx512f,avx512bw,avx512vl,avx512vbmi,avx512vbmi2"
            )]
            fn widest<const KIND: u8, S: Sink>(
                vectors: super::kernels::Avx512,
                scan: &Scan,
                blocks: Blocks<'_>,
                coder: &mut Coder,
                sink: &mut S,
            ) {
                code_with::<KIND, S>(vectors, scan, blocks, coder, sink);
            }
            // SAFETY: the CPU has these features.
            return unsafe { widest::<KIND, S>(vectors, scan, blocks, coder, sink) };
        }
        #[cfg(target_arch = "x86_64")]
        if let Some(vectors) = super::kernels::Avx2::get() {
            #[target_feature(enable = "avx2,bmi1,bmi2,lzcnt,popcnt")]
            fn wide<const KIND: u8, S: Sink>(
                vectors: super::kernels::Avx2,
                scan: &Scan,
                blocks: Blocks<'_>,
                coder: &mut Coder,
                sink: &mut S,
            ) {
                code_with::<KIND, S>(vectors, scan, blocks, coder, sink);
            }
            // SAFETY: the CPU has these features.
            return unsafe { wide::<KIND, S>(vectors, scan, blocks, coder, sink) };
        }
        code_with::<KIND, S>(Base, scan, blocks, coder, sink);
    }
    match scan.kind() {
        entropy::SEQUENTIAL => of::<{ entropy::SEQUENTIAL }, S>(scan, blocks, coder, sink),
        entropy::DC_ALONE => of::<{ entropy::DC_ALONE }, S>(scan, blocks, coder, sink),
        entropy::FIRST_AC => of::<{ entropy::FIRST_AC }, S>(scan, blocks, coder, sink),
        _ => of::<{ entropy::REFINED_AC }, S>(scan, blocks, coder, sink),
    }
}

/// `KIND` is that of the scan.
#[inline(always)]
pub(super) fn code_with<const KIND: u8, S: Sink>(
    vectors: impl Vectors,
    scan: &Scan,
    blocks: Blocks<'_>,
    coder: &mut Coder,
    sink: &mut S,
) {
    let mut state = sink.take();
    match blocks {
        Blocks::Alone(blocks) => {
            for block in blocks {
                coder.unit(sink, &mut state);
                coder.block::<KIND, S>(vectors, scan.first, block, sink, &mut state);
            }
        }
        Blocks::Units(components) => {
            let units = components
                .first()
                .map_or(0, |(shape, _)| shape.stride / shape.horizontal);
            for x in 0..units {
                coder.unit(sink, &mut state);
                for (number, (shape, blocks)) in components.iter().enumerate() {
                    for row in 0..shape.vertical {
                        let at = row * shape.stride + x * shape.horizontal;
                        for block in &blocks[at..at + shape.horizontal] {
                            let component = scan.first + number;
                            coder.block::<KIND, S>(vectors, component, block, sink, &mut state);
                        }
                    }
                }
            }
        }
        Blocks::Held(row) => {
            for sparse in row {
                coder.unit(sink, &mut state);
                coder.sparse::<KIND, S>(vectors, scan.first, 0, &sparse, sink, &mut state);
            }
        }
        Blocks::HeldUnits(planes, unit) => {
            /// The most rows of blocks in a unit.
            const ROWS: usize = 2;
            let mut rows = [[(&[][..], None); ROWS]; 3];
            for (rows, plane) in rows.iter_mut().zip(planes) {
                let vertical = plane.shape().vertical;
                for (row, number) in rows[..vertical].iter_mut().zip(unit * vertical..) {
                    *row = (plane.dc(number), Some(plane.row(number)));
                }
            }
            let first = planes[0].shape();
            for x in 0..first.stride / first.horizontal {
                coder.unit(sink, &mut state);
                for (number, (rows, plane)) in rows.iter_mut().zip(planes).enumerate() {
                    let horizontal = plane.shape().horizontal;
                    for (dc, row) in rows {
                        let Some(row) = row else { break };
                        for &dc in &dc[x * horizontal..(x + 1) * horizontal] {
                            let sparse = row.next().unwrap_or(Sparse::NONE);
                            coder.sparse::<KIND, S>(vectors, number, dc, &sparse, sink, &mut state);
                        }
                    }
                }
            }
        }
    }
    sink.put_back(state);
}

/// Codes the DC levels of a row of units.
fn code_dc<S: Sink>(planes: &[Plane], unit: usize, coder: &mut Coder, sink: &mut S) {
    let mut state = sink.take();
    let first = planes[0].shape();
    for x in 0..first.stride / first.horizontal {
        coder.unit(sink, &mut state);
        for (number, plane) in planes.iter().enumerate() {
            let Shape {
                horizontal,
                vertical,
                ..
            } = plane.shape();
            for row in unit * vertical..(unit + 1) * vertical {
                for &level in &plane.dc(row)[x * horizontal..(x + 1) * horizontal] {
                    coder.dc(number, level, sink, &mut state);
                }
            }
        }
    }
    sink.put_back(state);
}

/// Codes a scan from its first block to its last. `planes` are all of the
/// picture. `after` is called now and then.
pub(super) fn code_all<S: Sink, E>(
    scan: &Scan,
    planes: &[Plane],
    interval: u16,
    sink: &mut S,
    mut after: impl FnMut(&mut S) -> Result<(), E>,
) -> Result<(), E> {
    let mut coder = Coder::new(*scan, interval);
    let units_high = planes[0].shape().units_high;
    match scan.kind() {
        entropy::DC_ALONE => {
            for unit in 0..units_high {
                code_dc(planes, unit, &mut coder, sink);
                after(sink)?;
            }
        }
        entropy::SEQUENTIAL => {
            for unit in 0..units_high {
                code(scan, Blocks::HeldUnits(planes, unit), &mut coder, sink);
                after(sink)?;
            }
        }
        _ => {
            for row in planes[scan.first].rows() {
                code(scan, Blocks::Held(row), &mut coder, sink);
                after(sink)?;
            }
        }
    }
    coder.end(sink);
    Ok(())
}

/// The symbols of a scan.
fn count(scan: &Scan, planes: &[Plane], interval: u16) -> Counter {
    let mut counter = Counter::new();
    let Ok(()) = code_all(scan, planes, interval, &mut counter, |_| {
        Ok::<_, Infallible>(())
    });
    counter
}

/// Writes the data of a scan.
pub(super) fn write_with(
    scan: &Scan,
    planes: &[Plane],
    interval: u16,
    codes: &[Codes; TABLES],
    out: &mut dyn Output,
) -> Result<(), EncodeError> {
    let mut writer = Writer::new(codes, scan.low, Vec::with_capacity(PART));
    code_all(scan, planes, interval, &mut writer, |writer| {
        pass(writer.out(), out)
    })?;
    out.take(&mut writer.finish())
}

/// The tables a scan uses: made from counts, or the standard ones.
pub(super) fn tables_of(
    scan: &Scan,
    make: impl Fn(usize, &'static Standard) -> Table,
) -> [Option<Table>; TABLES] {
    std::array::from_fn(|number| {
        let (ac, chroma) = (number >= AC, number % AC == 1);
        let used = if ac { scan.has_ac() } else { scan.has_dc() }
            && if chroma {
                scan.first + scan.components > 1
            } else {
                scan.first == 0
            };
        used.then(|| {
            make(
                number,
                &STANDARD_HUFFMAN[usize::from(chroma)][usize::from(ac)],
            )
        })
    })
}

const NO_CODES: Codes = Codes {
    code: [0; 256],
    length: [0; 256],
};

pub(super) fn codes_of(tables: &[Option<Table>; TABLES]) -> Box<[Codes; TABLES]> {
    let mut codes = Box::new([NO_CODES; TABLES]);
    for (codes, table) in codes.iter_mut().zip(tables) {
        if let Some(table) = table {
            *codes = table.codes();
        }
    }
    codes
}

/// The bits of all the codes when the symbols come this often.
fn bits_of(codes: &Codes, counts: &Counts) -> u64 {
    let lengths = codes.length.iter().map(|&length| u64::from(length));
    lengths
        .zip(counts)
        .map(|(length, count)| length * count)
        .sum()
}

/// The scans of the AC coefficients of some components.
struct AcScans<'a> {
    room: &'a Room,
    /// All of the picture.
    planes: &'a [Plane],
    interval: u16,
    threads: usize,
    /// Those of [`tally::DIVISIONS`] that may be asked for.
    divisions: Range<usize>,
    /// The symbols of the scans that come first for their coefficients, by the
    /// component and the low bits they leave out.
    tallies: Vec<(usize, u32, Tally)>,
}

impl AcScans<'_> {
    /// Counts what is in several scans at once, where it is not there yet.
    fn tally(&mut self, scans: &[Scan]) {
        let from = self.tallies.len();
        for scan in scans.iter().filter(|scan| scan.high == 0) {
            let is_there =
                |tally: &(usize, u32, Tally)| (tally.0, tally.1) == (scan.first, scan.low);
            if !self.tallies.iter().any(is_there) {
                let tally = Tally::new(scan.low, self.interval, self.divisions.clone());
                self.tallies.push((scan.first, scan.low, tally));
            }
        }
        let planes = self.planes;
        let new = self.tallies[from..].iter_mut().collect();
        parallel::each(self.threads, new, |(number, _, tally)| {
            for row in planes[*number].rows() {
                tally.blocks(row);
            }
            tally.finish();
        });
    }

    /// Makes the tables for a scan.
    fn candidate(&self, scan: &Scan) -> Candidate {
        let table = AC + usize::from(scan.first > 0);
        let tallied = self.tallies.iter().find_map(|(first, _, tally)| {
            let counts = (*first == scan.first).then(|| tally.counts(scan));
            counts.flatten()
        });
        let (counts, plain) = if let Some(counts) = tallied {
            // The bits of the coefficients, or of the length of a run.
            let bits = |(symbol, count): (u64, &u64)| match (symbol >> 4, symbol & 15) {
                (15, 0) => 0,
                (run, 0) => run * count,
                (_, bits) => bits * count,
            };
            let plain = (0..).zip(&counts).map(bits).sum();
            (counts, plain)
        } else {
            let counter = count(scan, self.planes, self.interval);
            (counter.counts[table], counter.plain)
        };

        let tables = tables_of(scan, |_, _| Table::optimal(&counts));
        let mut header = Vec::new();
        markers::scan(&mut header, scan, &tables);
        let codes = codes_of(&tables)[table];
        Candidate {
            scan: *scan,
            least: header.len() + (bits_of(&codes, &counts) + plain).div_ceil(8) as usize,
            header,
            codes,
            size: None,
            coded: None,
        }
    }
}

impl Candidate {
    fn write(
        &self,
        planes: &[Plane],
        interval: u16,
        out: &mut dyn Output,
    ) -> Result<(), EncodeError> {
        out.take(&mut self.header.clone())?;
        let mut codes = Box::new([NO_CODES; TABLES]);
        codes[AC + usize::from(self.scan.first > 0)] = self.codes;
        write_with(&self.scan, planes, interval, &codes, out)
    }
}

impl Make for AcScans<'_> {
    fn count(&mut self, scans: &[Scan]) -> Vec<Candidate> {
        self.tally(scans);
        let mut candidates: Vec<Option<Candidate>> = scans.iter().map(|_| None).collect();
        let work = scans.iter().zip(&mut candidates).collect();
        parallel::each(self.threads, work, |(scan, candidate)| {
            *candidate = Some(self.candidate(scan));
        });
        candidates.into_iter().flatten().collect()
    }

    fn at_once(&self) -> usize {
        self.threads.max(1)
    }

    fn measure(&self, candidates: &mut [Candidate]) {
        let left = candidates
            .iter_mut()
            .filter(|candidate| candidate.size.is_none());
        parallel::each(self.threads, left.collect(), |candidate| {
            // Kept, it is not coded again if it is used.
            if let Some(mut kept) = self.room.keep(with_more(candidate.least))
                && candidate
                    .write(self.planes, self.interval, &mut kept)
                    .is_ok()
            {
                candidate.size = Some(kept.bytes().len());
                candidate.coded = Some(kept);
                return;
            }
            let mut length = Length(0);
            // Counting does not fail.
            if candidate
                .write(self.planes, self.interval, &mut length)
                .is_ok()
            {
                candidate.size = Some(length.0);
            }
        });
    }
}

/// A scan that holds DC coefficients, with tables made for it.
struct First {
    scan: Scan,
    header: Vec<u8>,
    codes: Box<[Codes; TABLES]>,
    /// As in [`Candidate`].
    least: usize,
}

impl First {
    fn new(scan: Scan, planes: &[Plane], interval: u16) -> Self {
        let counter = count(&scan, planes, interval);
        let tables = tables_of(&scan, |number, _| Table::optimal(&counter.counts[number]));
        let mut header = Vec::new();
        markers::scan(&mut header, &scan, &tables);
        let codes = codes_of(&tables);
        let coded = counter.counts.iter().zip(codes.iter());
        let coded: u64 = coded.map(|(counts, codes)| bits_of(codes, counts)).sum();
        Self {
            scan,
            least: header.len() + (coded + counter.plain).div_ceil(8) as usize,
            header,
            codes,
        }
    }

    fn write(
        mut self,
        planes: &[Plane],
        interval: u16,
        out: &mut dyn Output,
    ) -> Result<(), EncodeError> {
        out.take(&mut self.header)?;
        write_with(&self.scan, planes, interval, &self.codes, out)
    }
}

/// The most bytes a scan is thought to have of which this many are known. One in
/// 256 is all ones when all are as likely, and then takes one more.
const fn with_more(least: usize) -> usize {
    least + least / 128 + 16
}

/// Writes all scans of a file that has tables of its own, and what comes after
/// them. `header` is what comes before.
pub(super) fn write(
    options: &EncodeOptions<'_>,
    planes: &[Plane],
    mut header: Vec<u8>,
    out: &mut dyn Output,
) -> Result<(), EncodeError> {
    let count = planes.len();
    let interval = options.restart_interval;
    let threads = usize::from(options.threads);
    // Coded scans may take what the levels do not, of what the estimate has for
    // them.
    let unused = |plane: &Plane| {
        let shape = plane.shape();
        let most = shape.blocks_wide() * shape.blocks_high() * store::most(0);
        most.saturating_sub(plane.held())
    };
    let room = Room::new(planes.iter().map(unused).sum());
    let ac_scans = |threads| AcScans {
        room: &room,
        planes,
        interval,
        threads,
        divisions: match options.scans {
            Scans::Search => 0..tally::DIVISIONS.len(),
            Scans::Refined | Scans::Simple => tally::USUAL,
        },
        tallies: Vec::new(),
    };
    let mut rest = Vec::new();
    let first = if !options.progressive {
        Scan::sequential(count)
    } else {
        rest = match options.scans {
            Scans::Refined => ac_scans(threads).count(&scans::refined(count)),
            Scans::Simple => ac_scans(threads).count(&scans::simple(count)),
            Scans::Search => {
                let search = |components: Range<usize>, most_low, threads| {
                    let components: Vec<usize> = components.collect();
                    scans::search(&components, most_low, &mut ac_scans(threads))
                };
                // Luma and chroma are searched at once, each with its share of
                // the threads.
                let (mut luma, mut chroma) = (Found::default(), Found::default());
                let mut work = vec![(&mut luma, 0..1, 3)];
                if count > 1 {
                    work.push((&mut chroma, 1..count, 2));
                }
                let each = threads.div_ceil(work.len());
                parallel::each(threads, work, |(found, components, most_low)| {
                    *found = search(components, most_low, each);
                });
                scans::arrange(luma, chroma)
            }
        };
        scans::first(count)
    };
    let first = First::new(first, planes, interval);

    let sizes = rest
        .iter()
        .map(|scan| scan.size.unwrap_or(with_more(scan.least)));
    let whole = header.len() + with_more(first.least) + sizes.sum::<usize>() + markers::END.len();
    out.expect(whole)?;
    out.take(&mut header)?;
    drop(header);
    first.write(planes, interval, out)?;
    let write = |scan: &Candidate, out: &mut dyn Output| scan.write(planes, interval, out);
    if threads < 2 || rest.iter().all(|scan| scan.coded.is_some()) {
        for mut scan in rest {
            if let Some(kept) = &mut scan.coded {
                out.take(kept.bytes())?;
            } else {
                write(&scan, out)?;
            }
        }
    } else {
        // As many scans at a time as there are threads for.
        for scans in rest.chunks(threads) {
            let mut coded: Vec<_> = scans.iter().map(|_| Ok(Vec::new())).collect();
            let work = scans.iter().zip(&mut coded).collect();
            parallel::each(threads, work, |(scan, coded)| {
                let mut bytes = Vec::new();
                let size = scan.size.unwrap_or(with_more(scan.least));
                let result = bytes.expect(size).and_then(|()| write(scan, &mut bytes));
                *coded = result.map(|()| bytes);
            });
            for coded in coded {
                out.take(&mut coded?)?;
            }
        }
    }
    out.take(&mut markers::END.to_vec())
}
