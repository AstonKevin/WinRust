//! The index as a file, so that a start does not have to scan the drive.
use super::*;

pub(super) const MAGIC: &[u8; 8] = b"RSIDX002"; // 002: every name of a file with several
pub(super) const HEADER: usize = 8 + 7 * 8;

impl Index {
    pub(crate) fn snapshot_len(&self) -> usize {
        HEADER + 12 * self.ents.len() + 16 * self.links.len() + 8 * self.doubt.len() + self.arena.len()
    }

    /// Snapshot file: header, then the slots, the further names, the files in doubt, then the name arena. `jid`/`usn` = the
    /// journal position the snapshot is consistent with, so a later run can replay only what changed since.
    pub(crate) fn write_to(&self, w: &mut impl Write, jid: u64, usn: i64) -> io::Result<()> {
        w.write_all(MAGIC)?;
        for v in [jid, usn as u64, self.ents.len() as u64, self.arena.len() as u64, self.live as u64, self.links.len() as u64, self.doubt.len() as u64] {
            w.write_all(&v.to_le_bytes())?;
        }
        fn slot(w: &mut impl Write, e: &Ent) -> io::Result<()> {
            w.write_all(&e.parent.to_le_bytes())?;
            w.write_all(&e.off.to_le_bytes())?;
            w.write_all(&e.len.to_le_bytes())?;
            w.write_all(&[0, 0])
        }
        for e in &self.ents {
            slot(w, e)?;
        }
        for l in &self.links {
            w.write_all(&l.rec.to_le_bytes())?;
            slot(w, &{ l.name })?;
        }
        for frn in &self.doubt {
            w.write_all(&frn.to_le_bytes())?;
        }
        w.write_all(&self.arena)
    }

    /// The snapshot in a file. Read piece by piece: the whole file next to the index made of it was twice the memory at every start.
    pub(crate) fn read_file(path: &std::path::Path) -> Option<(Index, u64, i64)> {
        let f = fs::File::open(path).ok()?;
        let len = usize::try_from(f.metadata().ok()?.len()).ok()?;
        Self::read(&mut io::BufReader::with_capacity(1 << 18, f), len)
    }

    #[cfg(test)]
    pub(crate) fn read_from(b: &[u8]) -> Option<(Index, u64, i64)> {
        Self::read(&mut &b[..], b.len())
    }

    /// Inverse of write_to, `len` bytes. None for anything that is not a fully consistent snapshot: the arena is read
    /// back through `from_utf8_unchecked`, so every live name is re-validated here.
    fn read(r: &mut impl io::Read, len: usize) -> Option<(Index, u64, i64)> {
        fn take<const N: usize>(r: &mut impl io::Read) -> Option<[u8; N]> {
            let mut b = [0; N];
            r.read_exact(&mut b).ok()?;
            Some(b)
        }
        fn slot(r: &mut impl io::Read) -> Option<Ent> {
            let c = take::<12>(r)?;
            let int = |i: usize| u32::from_le_bytes([c[i], c[i + 1], c[i + 2], c[i + 3]]);
            Some(Ent { parent: int(0), off: int(4), len: u16::from_le_bytes([c[8], c[9]]) })
        }
        if len < HEADER || &take::<8>(r)? != MAGIC {
            return None;
        }
        let mut head = [0u64; 7];
        for n in &mut head { *n = u64::from_le_bytes(take(r)?); }
        let (jid, usn) = (head[0], head[1] as i64);
        let size = |i: usize| usize::try_from(head[i]).ok();
        let (n_ents, arena_len, live, n_links, n_doubt) = (size(2)?, size(3)?, size(4)?, size(5)?, size(6)?);
        if n_ents > MAX_REC || arena_len > MAX_ARENA || n_links > (u32::MAX - LINKS) as usize {
            return None;
        }
        let table = HEADER.checked_add(n_ents.checked_mul(12)?)?.checked_add(n_links.checked_mul(16)?)?.checked_add(n_doubt.checked_mul(8)?)?;
        if table.checked_add(arena_len) != Some(len) {
            return None; // before anything is allocated for these numbers
        }
        let (mut ents, mut links, mut doubt) = (Vec::with_capacity(n_ents), Vec::with_capacity(n_links), Vec::with_capacity(n_doubt));
        for _ in 0..n_ents { ents.push(slot(r)?); }
        for _ in 0..n_links { links.push(Link { rec: u32::from_le_bytes(take(r)?), name: slot(r)? }); }
        for _ in 0..n_doubt { doubt.push(u64::from_le_bytes(take(r)?)); }
        let mut arena = vec![0; arena_len];
        r.read_exact(&mut arena).ok()?;

        let mut used = 0usize;
        for e in ents.iter().copied().chain(links.iter().map(|l| l.name)) {
            let name = arena.get(e.off as usize..(e.off as usize).checked_add(e.len as usize)?);
            if e.len > 0 { std::str::from_utf8(name?).ok()?; }
            used = used.checked_add(e.len as usize)?;
        }
        if ents.iter().filter(|e| e.len > 0).count() != live || !links.is_sorted_by_key(|l| l.rec) || links.iter().any(|l| l.name.len == 0) {
            return None;
        }
        let mut idx = Index { ents, arena, live, garbage: arena_len.saturating_sub(used), settled: true, links, doubt, ..Self::default() };
        // no name is shared in it: an older version wrote it. Once; from the next snapshot on they are.
        if used <= arena_len { idx.compact(); }
        Some((idx, jid, usn))
    }
}
