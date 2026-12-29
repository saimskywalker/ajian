//! Reading and writing boxes in memory.

/// How many boxes one container may hold.
const MAX_KIDS: usize = 4096;

/// A box read from memory.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Bx<'a> {
    pub(crate) kind: [u8; 4],
    pub(crate) body: &'a [u8],
}

pub(crate) fn be16(data: &[u8], at: usize) -> Option<u16> {
    let bytes = data.get(at..at.checked_add(2)?)?;
    Some(u16::from_be_bytes(bytes.try_into().ok()?))
}

pub(crate) fn be32(data: &[u8], at: usize) -> Option<u32> {
    let bytes = data.get(at..at.checked_add(4)?)?;
    Some(u32::from_be_bytes(bytes.try_into().ok()?))
}

pub(crate) fn be64(data: &[u8], at: usize) -> Option<u64> {
    let bytes = data.get(at..at.checked_add(8)?)?;
    Some(u64::from_be_bytes(bytes.try_into().ok()?))
}

/// The boxes at the start of `data`, and whether they fill it exactly. A few
/// zeros left over are fine: QuickTime ends some containers with a zero word.
fn walk(data: &[u8]) -> (Vec<Bx<'_>>, bool) {
    let mut out = Vec::new();
    let mut rest = data;
    while !rest.is_empty() {
        if rest.len() < 8 {
            return (out, rest.iter().all(|&b| b == 0));
        }
        if out.len() >= MAX_KIDS {
            return (out, false);
        }
        let Some((bx, after)) = first(rest) else {
            return (out, false);
        };
        out.push(bx);
        rest = after;
    }
    (out, true)
}

fn first(data: &[u8]) -> Option<(Bx<'_>, &[u8])> {
    let kind = data.get(4..8)?.try_into().ok()?;
    let (header, size) = match be32(data, 0)? {
        0 => (8, data.len()),
        1 => (16, usize::try_from(be64(data, 8)?).ok()?),
        size => (8, usize::try_from(size).ok()?),
    };
    let body = data.get(header..size)?;
    Some((Bx { kind, body }, data.get(size..)?))
}

/// The boxes that fill `data` exactly.
pub(crate) fn boxes(data: &[u8]) -> Option<Vec<Bx<'_>>> {
    let (out, whole) = walk(data);
    whole.then_some(out)
}

/// The sound boxes at the start of `data`, whatever follows them.
pub(crate) fn leading(data: &[u8]) -> Vec<Bx<'_>> {
    walk(data).0
}

/// The body of the first box of type `kind`.
pub(crate) fn find<'a>(kids: &[Bx<'a>], kind: &[u8; 4]) -> Option<&'a [u8]> {
    kids.iter()
        .find(|kid| &kid.kind == kind)
        .map(|kid| kid.body)
}

/// Follows `path` of box types down from the boxes in `data`.
pub(crate) fn dig<'a>(data: &'a [u8], path: &[&[u8; 4]]) -> Option<&'a [u8]> {
    path.iter()
        .try_fold(data, |data, kind| find(&boxes(data)?, kind))
}

/// Appends a box of type `kind` whose body `fill` writes. `None` when it
/// grows past 4 GiB.
pub(crate) fn put(
    out: &mut Vec<u8>,
    kind: &[u8; 4],
    fill: impl FnOnce(&mut Vec<u8>) -> Option<()>,
) -> Option<()> {
    let start = out.len();
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(kind);
    fill(out)?;
    let size = u32::try_from(out.len().checked_sub(start)?).ok()?;
    out.get_mut(start..start.checked_add(4)?)?
        .copy_from_slice(&size.to_be_bytes());
    Some(())
}

/// Appends a box that is copied as it is.
pub(crate) fn copy(out: &mut Vec<u8>, bx: &Bx<'_>) -> Option<()> {
    put(out, &bx.kind, |out| {
        out.extend_from_slice(bx.body);
        Some(())
    })
}

pub(crate) fn put32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_be_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boxes_must_fill_their_container() {
        let mut data = Vec::new();
        put(&mut data, b"free", |out| {
            put32(out, 7);
            Some(())
        })
        .unwrap();
        assert_eq!(boxes(&data).unwrap()[0].body, [0, 0, 0, 7]);
        data.extend_from_slice(&[0; 4]);
        assert_eq!(boxes(&data).unwrap().len(), 1);
        data.push(1);
        assert!(boxes(&data).is_none());
        assert_eq!(leading(&data).len(), 1);
        assert!(boxes(&[0, 0, 0, 4, b'f', b'r', b'e', b'e']).is_none());
    }
}
