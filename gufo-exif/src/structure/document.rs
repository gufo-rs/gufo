mod high_level;
mod type_lookup;

use std::collections::BTreeMap;
use std::ops::Range;

use gufo_common::exif::{IfdId, TagIfd};
use gufo_common::math::cheq;

use super::Ifd;
use crate::Error;
use crate::structure::util::Endieness;
use crate::structure::{Entry, Parser, Type, Typed, ValueOrOffset};

/// Exif Document
///
/// Access to the lower lying structures of an Exif document.
#[derive(Debug)]
pub struct Document<'a> {
    ifds: BTreeMap<IfdId, (usize, Ifd<'a>)>,
    data: Vec<(usize, &'a mut [u8])>,
    pub(crate) endieness: Endieness,
    primary_ifd_offset: &'a mut [u8],
    pub(crate) index_size: usize,
    pub(crate) n_entries_size: usize,
    pub(crate) entry_size: usize,
}

pub struct EntryTyped {
    pub tag_ifd: TagIfd,
    pub count: usize,
    pub type_: Type,
    pub data: Result<Typed, Error>,
}

pub struct EntryData<'a> {
    pub n_entry: usize,
    pub count: usize,
    pub type_: Type,
    pub data: &'a mut [u8],
}

impl<'a> Document<'a> {
    pub fn for_mut_slice(data: &'a mut [u8]) -> Result<Self, Error> {
        let mut file_parser = Parser::new(data)?;

        let ifds = file_parser.parse()?;
        let endieness = file_parser.endieness();
        let index_size = file_parser.index_size();
        let n_entries_size = file_parser.n_entries_size();
        let entry_size = file_parser.entry_size();

        let (primary_ifd_offset, data) = file_parser.data();

        Ok(Self {
            ifds,
            data,
            endieness,
            primary_ifd_offset,
            index_size,
            n_entries_size,
            entry_size,
        })
    }

    pub fn insert_entry(&mut self, tag_ifd: TagIfd, value: Typed) -> Result<Vec<u8>, Error> {
        use gufo_common::exif::Tag;

        if self.entry(tag_ifd).is_some() {
            return Err(Error::other("Entry already exists."));
        }

        let parent = match tag_ifd.ifd {
            IfdId::Primary => None,
            IfdId::Exif => Some((IfdId::Primary, Tag::EXIF_IFD_POINTER)),
            IfdId::Gps => Some((IfdId::Primary, Tag::GPS_INFO_IFD_POINTER)),
            IfdId::Interoperability => Some((IfdId::Exif, Tag::INTEROPERABILITY_IFD_POINTER)),
            IfdId::Thumbnail | IfdId::MakerNote => {
                return Err(Error::other(
                    "Inserting entries in this IFD is not supported.",
                ));
            }
        };

        let Some((ifd_pos, ifd)) = self.ifds.get(&tag_ifd.ifd) else {
            return Err(Error::other("Target IFD does not exist."));
        };
        let ifd_pos = *ifd_pos;
        let old_entry_count = ifd.n_entries();
        let new_entry_count = old_entry_count.checked_add(1).ok_or(Error::IndexOverflow)?;
        let mut table = ifd.serialize();
        let old_table_len = table.len();
        let n_entries_size = self.n_entries_size;
        let entry_size = self.entry_size;
        let index_size = self.index_size;
        let endieness = self.endieness;

        let mut raw = self.serialize()?;
        let table_end = ifd_pos
            .checked_add(old_table_len)
            .ok_or(Error::IndexOverflow)?;
        if raw.len() < table_end {
            return Err(Error::IndexOverflow);
        }

        let count_bytes = encode_count(new_entry_count, n_entries_size, endieness)?;
        table[..n_entries_size].copy_from_slice(&count_bytes);

        let encoded_value = value.serialize(endieness);
        let count = value.count()?;
        let mut new_entry = Vec::with_capacity(entry_size);
        new_entry.extend_from_slice(&endieness.u16_to_bytes(tag_ifd.tag.0));
        new_entry.extend_from_slice(&endieness.u16_to_bytes(value.type_().u16()));
        new_entry.extend_from_slice(&encode_count(count, index_size, endieness)?);

        if encoded_value.len() <= index_size {
            new_entry.extend_from_slice(&encoded_value);
            let padding = index_size
                .checked_sub(encoded_value.len())
                .ok_or(Error::IndexOverflow)?;
            let padded_len = new_entry
                .len()
                .checked_add(padding)
                .ok_or(Error::IndexOverflow)?;
            new_entry.resize(padded_len, 0);
        } else {
            while raw.len() % 2 != 0 {
                raw.push(0);
            }
            let value_offset = raw.len();
            new_entry.extend_from_slice(&encode_count(value_offset, index_size, endieness)?);
            raw.extend_from_slice(&encoded_value);
        }
        if new_entry.len() != entry_size {
            return Err(Error::IndexOverflow);
        }

        let mut insertion_index = old_entry_count;
        for index in 0..old_entry_count {
            let start = index
                .checked_mul(entry_size)
                .and_then(|offset| n_entries_size.checked_add(offset))
                .ok_or(Error::IndexOverflow)?;
            let end = start.checked_add(2).ok_or(Error::IndexOverflow)?;
            let tag = table.get(start..end).ok_or(Error::IndexOverflow)?;
            let existing_tag = match endieness {
                Endieness::Big => u16::from_be_bytes([tag[0], tag[1]]),
                Endieness::Litte => u16::from_le_bytes([tag[0], tag[1]]),
            };
            if existing_tag > tag_ifd.tag.0 {
                insertion_index = index;
                break;
            }
        }
        let insert_pos = insertion_index
            .checked_mul(entry_size)
            .and_then(|offset| n_entries_size.checked_add(offset))
            .ok_or(Error::IndexOverflow)?;
        table.splice(insert_pos..insert_pos, new_entry);

        while raw.len() % 2 != 0 {
            raw.push(0);
        }
        let new_ifd_pos = raw.len();
        raw.extend_from_slice(&table);

        if let Some((parent_ifd, parent_tag)) = parent {
            let Some((parent_pos, _)) = self.ifds.get(&parent_ifd) else {
                return Err(Error::other("Parent IFD does not exist."));
            };
            let parent_pos = *parent_pos;
            let entry_index = self
                .ifds
                .get(&parent_ifd)
                .and_then(|(_, ifd)| ifd.list_entry_relative_offset(parent_tag))
                .ok_or_else(|| Error::other("Parent IFD pointer does not exist."))?;
            let pointer_value_offset = entry_size
                .checked_sub(index_size)
                .ok_or(Error::IndexOverflow)?;
            let pointer_pos = parent_pos
                .checked_add(n_entries_size)
                .and_then(|x| x.checked_add(entry_index.checked_mul(entry_size)?))
                .and_then(|x| x.checked_add(pointer_value_offset))
                .ok_or(Error::IndexOverflow)?;
            let pointer_end = pointer_pos
                .checked_add(index_size)
                .ok_or(Error::IndexOverflow)?;
            raw.get_mut(pointer_pos..pointer_end)
                .ok_or(Error::IndexOverflow)?
                .copy_from_slice(&encode_count(new_ifd_pos, index_size, endieness)?);
        } else {
            let pointer_pos: usize = if index_size == 4 { 4 } else { 8 };
            let pointer_end = pointer_pos
                .checked_add(index_size)
                .ok_or(Error::IndexOverflow)?;
            raw.get_mut(pointer_pos..pointer_end)
                .ok_or(Error::IndexOverflow)?
                .copy_from_slice(&encode_count(new_ifd_pos, index_size, endieness)?);
        }

        Ok(raw)
    }

    pub fn serialize(&mut self) -> Result<Vec<u8>, Error> {
        let mut data = self
            .data
            .iter()
            .map(|(pos, data)| (*pos, data.to_vec()))
            .collect::<Vec<_>>();

        data.push((4, self.primary_ifd_offset.to_vec()));

        let ifd_data = self
            .ifds()
            .values()
            .map(|(pos, ifd)| (*pos, ifd.serialize()))
            .collect::<Vec<_>>();

        data.extend(ifd_data);

        data.sort_by_key(|(pos, _)| *pos);

        let mut vec = Vec::new();
        for (pos, fragment) in data {
            if vec.len() != pos {
                return Err(Error::other(format!(
                    "Document fragments do not fit together. Want to insert at {pos} but at currently at {}",
                    vec.len()
                )));
            }
            vec.extend(fragment);
        }

        Ok(vec)
    }

    pub fn entries(
        &mut self,
    ) -> Result<BTreeMap<IfdId, BTreeMap<gufo_common::exif::Tag, EntryTyped>>, Error> {
        let mut entries = Vec::new();

        for (ifd_id, (_, list)) in self.ifds.iter_mut() {
            for entry in list.entries()?.values() {
                let tag_ifd = TagIfd::new(entry.tag(), *ifd_id);

                entries.push((tag_ifd, entry.count()?, entry.type_()));
            }
        }

        let mut xs = BTreeMap::new();

        for (tag_ifd, count, type_) in entries {
            let y = xs.entry(tag_ifd.ifd).or_insert_with(BTreeMap::new);

            let data = self
                .lookup(tag_ifd)
                .transpose()
                .ok_or_else(|| {
                    Error::Other(format!(
                        "Couldn't find tag_ifd, but it should haven been there: {tag_ifd:?}."
                    ))
                })
                .flatten();

            let x = EntryTyped {
                tag_ifd,
                count,
                type_,
                data,
            };

            y.insert(tag_ifd.tag, x);
        }

        Ok(xs)
    }

    pub fn list_entry_offset(&self, tag_ifd: TagIfd) -> Option<usize> {
        let (ifd_offset, ifd) = self.ifds.get(&tag_ifd.ifd)?;

        let entry_relative_offset = ifd.list_entry_relative_offset(tag_ifd.tag)?;

        Some(ifd_offset + entry_relative_offset)
    }

    pub fn ifd(&mut self, ifd: IfdId) -> Option<&mut Ifd<'a>> {
        Some(&mut self.ifds.get_mut(&ifd)?.1)
    }

    pub fn ifd_pos(&mut self, ifd: IfdId) -> Option<&mut (usize, Ifd<'a>)> {
        self.ifds.get_mut(&ifd)
    }

    pub fn entry(&mut self, tag_ifd: TagIfd) -> Option<(usize, Entry<'_>)> {
        let ifd: &mut Ifd<'a> = self.ifd(tag_ifd.ifd)?;
        crate::forall_formats!(Ifd, ifd, ifd, {
            let entry = ifd.entries.get_full_mut(&tag_ifd.tag.0)?;
            Some((entry.0, entry.2.as_entry()))
        })
    }

    pub fn entry_data(&mut self, tag_ifd: TagIfd) -> Result<Option<EntryData<'_>>, Error> {
        let Some(ifd) = self.ifd(tag_ifd.ifd) else {
            return Ok(None);
        };

        let Some((n_entry, type_, count, value_or_offset)) = crate::forall_formats!(
            Ifd,
            ifd,
            ifd,
            ifd.entries
                .get_full_mut(&tag_ifd.tag.0)
                .map(|(n_entry, _, x)| (n_entry, x.type_(), x.count(), x.value_or_offset()))
        ) else {
            return Ok(None);
        };

        let value_or_offset = value_or_offset?;
        let count = count?;

        let offset = if let ValueOrOffset::Offset(offset) = value_or_offset {
            Some(offset)
        } else {
            None
        };

        let data = if let Some(offset) = offset {
            let len = (cheq(count) * type_.size()).check()?;
            let data_range = offset..(cheq(offset) + len).check()?;
            self.data(data_range.clone())
                .ok_or(Error::IndexNotFound(data_range))?
        } else {
            let Some(ifd) = self.ifd(tag_ifd.ifd) else {
                return Ok(None);
            };

            let value_or_offset = crate::forall_formats!(
                Ifd,
                ifd,
                ifd,
                ifd.entries
                    .get_mut(&tag_ifd.tag.0)
                    .map(|x| x.value_or_offset())
                    .transpose()?
            );

            let Some(value_or_offset) = value_or_offset else {
                return Ok(None);
            };

            if let ValueOrOffset::Value(value) = value_or_offset {
                value
            } else {
                unreachable!()
            }
        };

        Ok(Some(EntryData {
            n_entry,
            type_,
            count,
            data,
        }))
    }

    pub fn data(&mut self, range: Range<usize>) -> Option<&mut [u8]> {
        self.data
            .iter_mut()
            .find(|(p, x)| *p <= range.start && range.end <= p + x.len())
            .and_then(|(p, x)| x.get_mut(range.start - *p..range.end - *p))
    }

    pub fn data_blocks(&mut self) -> &[(usize, &mut [u8])] {
        &self.data
    }

    pub fn ifds(&mut self) -> &mut BTreeMap<IfdId, (usize, Ifd<'a>)> {
        &mut self.ifds
    }
}

fn encode_count(value: usize, size: usize, endieness: Endieness) -> Result<Vec<u8>, Error> {
    match size {
        2 => Ok(endieness.u16_to_bytes(value.try_into()?).to_vec()),
        4 => Ok(endieness.u32_to_bytes(value.try_into()?).to_vec()),
        8 => {
            let value: u64 = value.try_into()?;
            Ok(match endieness {
                Endieness::Big => value.to_be_bytes(),
                Endieness::Litte => value.to_le_bytes(),
            }
            .to_vec())
        }
        _ => Err(Error::IndexOverflow),
    }
}
