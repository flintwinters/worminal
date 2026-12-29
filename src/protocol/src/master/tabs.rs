use super::{invalid, io, Output};

pub fn next_id(next: &mut u32) -> Option<u32> {
    let id = *next;
    if id == 0 {
        return None;
    }
    *next = id.checked_add(1)?;
    Some(id)
}

pub fn reorder<T, L: PartialEq>(
    tabs: &mut [T],
    index: usize,
    position: usize,
    breaking: bool,
    host_of: impl Fn(&T) -> Option<&[u8]>,
    group_of: impl Fn(&T) -> Option<(Option<&[u8]>, L)>,
) -> usize {
    let position = position.min(tabs.len().saturating_sub(1));
    if index >= tabs.len() || index == position {
        return index;
    }
    let group = |i: usize| tabs.get(i + usize::from(i >= index)).and_then(&group_of);
    if let Some(before) = position.checked_sub(1).and_then(group) {
        if group(position).as_ref() == Some(&before)
            && (before.0 != host_of(&tabs[index])
                || (!breaking && group_of(&tabs[index]).as_ref() != Some(&before)))
        {
            return index;
        }
    }
    if position < index {
        tabs[position..=index].rotate_right(1)
    } else {
        tabs[index..=position].rotate_left(1)
    }
    position
}
pub fn group_position<'a, T, G: PartialEq>(
    tabs: &'a [T],
    index: usize,
    group_of: impl Fn(&'a T) -> Option<G>,
) -> Option<usize> {
    let group = group_of(tabs.get(index)?);
    let same = |i: &usize| *i != index && group_of(&tabs[*i]) == group;
    if group.is_some()
        && [index.wrapping_sub(1), index + 1]
            .iter()
            .any(|i| *i < tabs.len() && same(i))
    {
        return None;
    }
    let nearest = group
        .is_some()
        .then(|| {
            (0..tabs.len())
                .filter(same)
                .min_by_key(|i| i.abs_diff(index))
        })
        .flatten();
    let Some(nearest) = nearest else {
        let before = index.checked_sub(1).and_then(|i| tabs.get(i))?;
        let after = tabs.get(index + 1)?;
        let previous = group_of(before);
        if previous.is_none() || previous != group_of(after) {
            return None;
        }
        let mut end = index + 1;
        while tabs
            .get(end + 1)
            .is_some_and(|tab| group_of(tab) == previous)
        {
            end += 1;
        }
        return Some(end);
    };
    // After removal, tabs past `index` shift down one.
    Some(if nearest < index {
        nearest + 1
    } else {
        nearest
    })
}

pub const MAX_CATALOG_TABS: usize = 4096;
pub const MAX_CATALOG_COLORS: usize = 270;

pub fn catalog_header(
    output: &mut impl Output,
    count: usize,
    closed: u32,
    fallback: u32,
) -> io::Result<()> {
    if count > MAX_CATALOG_TABS {
        return Err(invalid("Too many tabs"));
    }
    for value in [count as u32, closed, fallback] {
        output.word(value)?
    }
    Ok(())
}
#[derive(Default)]
pub struct Record<'a> {
    pub id: u32,
    pub browser: bool,
    pub url: &'a [u8],
    pub mode: u32,
    pub cursor: u32,
    pub title: &'a [u8],
    pub directory: &'a [u8],
}
impl Record<'_> {
    pub fn encode(&self, output: &mut impl Output, colors: &[impl AsRef<[u8]>]) -> io::Result<()> {
        if colors.len() > MAX_CATALOG_COLORS {
            return Err(invalid("Invalid tab record"));
        }
        output.word(self.id)?;
        output.word(u32::from(self.browser))?;
        output.string(self.url)?;
        output.word(self.mode)?;
        output.word(self.cursor)?;
        output.string(self.title)?;
        output.string(self.directory)?;
        output.word(colors.len() as u32)?;
        for color in colors {
            output.string(color.as_ref())?;
        }
        Ok(())
    }
}
pub fn catalog<'a>(
    storage: &'a mut [u8],
    records: &[Record<'_>],
    closed: u32,
    fallback: u32,
) -> io::Result<&'a [u8]> {
    let mut writer = super::Writer::new(storage);
    catalog_header(&mut writer, records.len(), closed, fallback)?;
    for (index, record) in records.iter().enumerate() {
        if record.id == 0
            || records[..index]
                .iter()
                .any(|previous| previous.id == record.id)
        {
            return Err(invalid("Invalid tab ID"));
        }
        record.encode(&mut writer, &[] as &[&[u8]])?;
    }
    Ok(&writer.storage[..writer.used])
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fixed_storage_preserves_groups() {
        let mut tabs = [1, 2, 2, 1];
        fn group(id: &u8) -> Option<(Option<&[u8]>, u8)> {
            Some((None, *id))
        }
        assert_eq!(group_position(&tabs, 0, group), Some(3));
        assert_eq!(reorder(&mut tabs, 0, 1, false, |_| None, group), 0);
        assert_eq!(reorder(&mut tabs, 0, 3, false, |_| None, group), 3);
        assert_eq!(tabs, [2, 2, 1, 1]);
        let mut next = u32::MAX;
        assert_eq!(next_id(&mut next), None);
        assert_eq!(next, u32::MAX);
    }
}
