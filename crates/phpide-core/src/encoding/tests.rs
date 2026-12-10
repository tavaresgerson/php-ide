use super::*;

fn choice(label: &str) -> Encoding {
    Encoding::choices()
        .into_iter()
        .find(|e| e.label() == label)
        .unwrap_or_else(|| panic!("no choice {label}"))
}

fn shift_jis(text: &str) -> Vec<u8> {
    encoding_rs::SHIFT_JIS.encode(text).0.into_owned()
}

#[test]
fn utf8_reads_as_utf8_and_saves_the_same_bytes() {
    let bytes = "<?php echo 'Olá, 日本 😀';\r\n".as_bytes();
    let (text, found) = detect(bytes).unwrap();
    assert_eq!(found, Encoding::utf8());
    assert_eq!(found.label(), "UTF-8");
    assert_eq!(found.encode(&text).unwrap(), bytes);
}

#[test]
fn utf8_with_a_nul_byte_still_opens_as_before() {
    let (text, found) = detect(b"a\0b").unwrap();
    assert_eq!((text.as_str(), found), ("a\0b", Encoding::utf8()));
}

#[test]
fn a_byte_order_mark_stays_out_of_the_text_and_comes_back_on_save() {
    let bytes = b"\xEF\xBB\xBF<?php\n";
    let (text, found) = detect(bytes).unwrap();
    assert_eq!(text, "<?php\n");
    assert_eq!(found.label(), "UTF-8 with BOM");
    assert!(found.matches(choice("UTF-8 with BOM")));
    assert!(!found.matches(Encoding::utf8()));
    assert_eq!(found.encode(&text).unwrap(), bytes);

    for label in ["UTF-16LE", "UTF-16BE"] {
        let marked = choice(label).encode("<?php 'é😀';\n").unwrap();
        let (text, found) = detect(&marked).unwrap();
        assert_eq!(text, "<?php 'é😀';\n");
        assert_eq!(found.label(), label);
        assert_eq!(found.encode(&text).unwrap(), marked);
    }
}

#[test]
fn latin1_reads_as_windows_1252_and_saves_the_same_bytes() {
    let bytes = b"<?php echo 'Ol\xe1, a\xe7\xe3o \x80';\n";
    let (text, found) = detect(bytes).unwrap();
    assert_eq!(text, "<?php echo 'Olá, ação €';\n");
    assert_eq!(found, Encoding::fallback());
    assert_eq!(found.label(), "windows-1252");
    assert_eq!(found.description(), "windows-1252 - Western, ISO-8859-1");
    assert_eq!(found.encode(&text).unwrap(), bytes);
}

#[test]
fn every_byte_survives_the_windows_1252_round_trip() {
    // No NUL: with it the bytes would be a binary file.
    let bytes: Vec<u8> = (1..=255).collect();
    let (text, found) = detect(&bytes).unwrap();
    assert_eq!(found, Encoding::fallback());
    assert_eq!(found.encode(&text).unwrap(), bytes);
}

#[test]
fn a_binary_file_does_not_open() {
    let error = detect(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\xff").unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    assert_eq!(error.to_string(), "binary file");
}

#[test]
fn saving_refuses_a_character_the_encoding_cannot_store() {
    let error = Encoding::fallback()
        .encode("<?php\necho '😀';\n")
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    let message = error.to_string();
    assert!(message.contains("windows-1252 cannot store"), "{message}");
    assert!(
        message.contains("😀") && message.contains("line 2"),
        "{message}"
    );
    assert!(message.contains("UTF-8"), "{message}");
}

#[test]
fn reopening_reads_the_same_bytes_in_another_encoding() {
    let bytes = shift_jis("<?php echo '日本';\n");
    let (guess, found) = detect(&bytes).unwrap();
    assert_eq!(found, Encoding::fallback());
    assert_ne!(guess, "<?php echo '日本';\n");

    let (text, found) = choice("Shift_JIS").decode(&bytes).unwrap();
    assert_eq!(text, "<?php echo '日本';\n");
    assert_eq!(found.description(), "Shift_JIS - Japanese");
    assert_eq!(found.encode(&text).unwrap(), bytes);

    let error = Encoding::utf8().decode(&bytes).unwrap_err();
    assert_eq!(error.to_string(), "the file is not valid UTF-8");
    assert!(choice("UTF-16LE").decode(b"odd").is_err());
}

#[test]
fn reopening_refuses_bytes_that_would_not_save_back_unchanged() {
    // Two Shift_JIS spellings of the same character (NEC and IBM rows):
    // reading is fine, but saving would write the other spelling.
    let duplicate = b"\xED\x40";
    let error = choice("Shift_JIS").decode(duplicate).unwrap_err();
    assert!(error
        .to_string()
        .contains("would not save the file back unchanged"));
}

#[test]
fn a_file_changed_on_disk_keeps_the_encoding_the_user_picked() {
    let sjis = choice("Shift_JIS");
    let (text, found) = redetect(&shift_jis("'本'\n"), sjis).unwrap();
    assert_eq!((text.as_str(), found), ("'本'\n", sjis));

    // Only ASCII left: still the file's encoding, not UTF-8.
    let (_, found) = redetect(b"<?php\n", sjis).unwrap();
    assert_eq!(found, sjis);
    let (_, found) = redetect(b"<?php\n", Encoding::fallback()).unwrap();
    assert_eq!(found, Encoding::fallback());

    // Real UTF-8 wins, and a new byte order mark too.
    let (_, found) = redetect("'é'".as_bytes(), Encoding::fallback()).unwrap();
    assert_eq!(found, Encoding::utf8());
    let (_, found) = redetect(b"\xEF\xBB\xBFa", Encoding::utf8()).unwrap();
    assert_eq!(found.label(), "UTF-8 with BOM");
    let (_, found) = redetect(b"a", choice("UTF-8 with BOM")).unwrap();
    assert_eq!(found, Encoding::utf8());

    // UTF-16 without a byte order mark looks like UTF-8 full of NULs, or
    // binary: it stays UTF-16.
    let plain = Encoding::plain(UTF_16LE);
    for text in ["<?php\n", "<?php 'é';\n"] {
        let bytes = plain.encode(text).unwrap();
        let (read, found) = redetect(&bytes, plain).unwrap();
        assert_eq!((read.as_str(), found), (text, plain));
    }
    assert!(detect(&plain.encode("<?php\n").unwrap())
        .unwrap()
        .0
        .contains('\0'));
    assert!(detect(&plain.encode("'é'\n").unwrap()).is_err());
}

#[test]
fn read_and_write_go_through_the_disk() {
    let dir = std::env::temp_dir().join(format!("phpide-encoding-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("legacy.php");
    fs::write(&path, b"'caf\xe9'\n").unwrap();
    let (text, found) = read(&path).unwrap();
    assert_eq!(text, "'café'\n");
    write(&path, "'café crème'\n", found).unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"'caf\xe9 cr\xe8me'\n");
    assert!(write(&path, "'😀'\n", found).is_err());
    assert_eq!(fs::read(&path).unwrap(), b"'caf\xe9 cr\xe8me'\n");
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn every_choice_reads_back_what_it_writes() {
    for encoding in Encoding::choices() {
        let bytes = encoding.encode("<?php echo 'abc';\r\n").unwrap();
        let (text, found) = encoding.decode(&bytes).unwrap();
        assert_eq!(text, "<?php echo 'abc';\r\n", "{}", encoding.label());
        assert!(found.matches(encoding), "{}", encoding.label());
    }
}
