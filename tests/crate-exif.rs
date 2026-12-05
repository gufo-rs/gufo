#[test]
fn exif_user_comment_gthumb() {
    let data = std::fs::read("test-images/exif/gthumb/user_comment.jpg").unwrap();
    let metadata = gufo::Metadata::for_guessed(data).unwrap();
    assert_eq!(
        metadata.user_comment().as_deref(),
        Some("A somewhat longer comment")
    );
}

#[test]
fn exif_insert_missing_primary_entry() {
    use gufo_common::exif::{IfdId, Tag, TagIfd};

    let jpeg = gufo_jpeg::Jpeg::new(include_bytes!("../gufo-exif/example.jpg").to_vec()).unwrap();
    let exif_data = jpeg.exif_data().next().unwrap().to_vec();
    let mut exif = gufo_exif::ExifOwned::for_vec(exif_data).unwrap();
    let tag_ifd = gufo_common::field::Orientation.into();
    let value = gufo_exif::Typed::Short(vec![
        gufo_common::orientation::Orientation::Rotation180 as u16,
    ]);

    exif.update_entry(tag_ifd, value).unwrap();

    let inline_tag = TagIfd::new(Tag(0x0001), IfdId::Primary);
    exif.update_entry(inline_tag, gufo_exif::Typed::Short(vec![123]))
        .unwrap();

    let reparsed = gufo_exif::ExifOwned::for_vec(exif.serialize().unwrap()).unwrap();
    assert_eq!(
        reparsed
            .document(|document| document.lookup(tag_ifd))
            .unwrap(),
        Some(gufo_exif::Typed::Short(vec![
            gufo_common::orientation::Orientation::Rotation180 as u16,
        ]))
    );
    assert_eq!(
        reparsed
            .document(|document| document.lookup(inline_tag))
            .unwrap(),
        Some(gufo_exif::Typed::Short(vec![123]))
    );
}

#[test]
fn exif_insert_missing_nested_entry() {
    use gufo_common::exif::{IfdId, Tag, TagIfd};

    let jpeg = gufo_jpeg::Jpeg::new(include_bytes!("../gufo-exif/example.jpg").to_vec()).unwrap();
    let exif_data = jpeg.exif_data().next().unwrap().to_vec();
    let mut exif = gufo_exif::ExifOwned::for_vec(exif_data).unwrap();
    let tag_ifd = TagIfd::new(Tag(0xC7A1), IfdId::Exif);
    let value = gufo_exif::Typed::Ascii(b"external entry payload".to_vec());

    exif.update_entry(tag_ifd, value).unwrap();

    let reparsed = gufo_exif::ExifOwned::for_vec(exif.serialize().unwrap()).unwrap();
    assert_eq!(
        reparsed
            .document(|document| document.lookup(tag_ifd))
            .unwrap(),
        Some(gufo_exif::Typed::Ascii(b"external entry payload".to_vec()))
    );
}

#[test]
fn exif_borrowed_store_rejects_missing_entry_without_mutating() {
    use gufo_common::exif::{IfdId, Tag, TagIfd};

    let jpeg = gufo_jpeg::Jpeg::new(include_bytes!("../gufo-exif/example.jpg").to_vec()).unwrap();
    let mut exif_data = jpeg.exif_data().next().unwrap().to_vec();
    let before = exif_data.clone();
    let tag_ifd = TagIfd::new(Tag(0xC7A1), IfdId::Primary);
    let mut exif = gufo_exif::Exif::for_mut_slice(&mut exif_data).unwrap();

    assert!(
        exif.update_entry(tag_ifd, gufo_exif::Typed::Ascii(b"new".to_vec()))
            .is_err()
    );
    drop(exif);
    assert_eq!(exif_data, before);
}

#[test]
fn exif_update_diff_rejects_insertions_without_mutating() {
    use gufo_common::exif::{IfdId, Tag, TagIfd};

    let jpeg = gufo_jpeg::Jpeg::new(include_bytes!("../gufo-exif/example.jpg").to_vec()).unwrap();
    let exif_data = jpeg.exif_data().next().unwrap().to_vec();
    let mut exif = gufo_exif::ExifOwned::for_vec(exif_data).unwrap();
    let tag_ifd = TagIfd::new(Tag(0xC7A1), IfdId::Primary);
    let before = exif.serialize().unwrap();

    assert!(
        exif.update_entry_diff(tag_ifd, gufo_exif::Typed::Ascii(b"new".to_vec()))
            .is_err()
    );
    assert_eq!(exif.serialize().unwrap(), before);
}

#[test]
fn exif_delete_entry() {
    let data = std::fs::read("test-images/exif/gthumb/user_comment.jpg").unwrap();
    let (metadata, _) = gufo::RawMetadata::for_guessed(data).unwrap();
    let data = metadata.exif[0].clone();

    let mut exif = gufo_exif::ExifOwned::for_vec(data).unwrap();
    let deleted = exif.delete(gufo_common::field::UserComment.into()).unwrap();
    assert_eq!(deleted, true);
}
