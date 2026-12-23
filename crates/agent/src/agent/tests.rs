use super::*;
use telefs_telegram::auth::AuthError;

#[test]
fn every_category_is_reached_by_each_of_its_extensions_and_mime_types() {
    let extensions: [(&str, &str); 6] = [
        (
            "Programs",
            "exe msi dll sys bat cmd ps1 sh appx msix apk deb rpm dmg pkg",
        ),
        ("Archives", "zip rar 7z tar gz tgz bz2 xz zst cab iso"),
        (
            "Photos",
            "png jpg jpeg gif bmp webp tif tiff heic heif avif",
        ),
        ("Videos", "mp4 m4v mov avi mkv webm wmv mpeg mpg 3gp"),
        ("Music", "mp3 wav flac aac m4a ogg opus wma alac"),
        (
            "Documents",
            "pdf txt md rtf csv tsv doc docx xls xlsx ppt pptx odt ods odp epub",
        ),
    ];
    for (category, list) in extensions {
        for extension in list.split_whitespace() {
            for name in [
                format!("file.{extension}"),
                format!("FILE.{}", extension.to_uppercase()),
            ] {
                assert_eq!(document_category(&name, None), category, "{name}");
            }
        }
    }
    for (category, mime) in [
        ("Programs", "application/x-msdownload"),
        ("Programs", "application/vnd.microsoft.portable-executable"),
        ("Archives", "application/zip"),
        ("Archives", "application/x-7z-compressed"),
        ("Archives", "application/x-rar-compressed"),
        ("Photos", "IMAGE/PNG"),
        ("Videos", "video/quicktime"),
        ("Music", "audio/ogg"),
        ("Documents", "text/plain"),
        ("Documents", "application/pdf"),
        ("Documents", "application/msword"),
        (
            "Documents",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        ),
        ("Other", "application/octet-stream"),
    ] {
        assert_eq!(document_category("unnamed", Some(mime)), category, "{mime}");
    }
    for name in ["unnamed", "blob.data", "trailing."] {
        assert_eq!(document_category(name, None), "Other", "{name}");
    }
}

#[test]
fn imported_documents_are_categorized_by_mime_and_safe_file_name() {
    assert_eq!(document_category("photo.bin", Some("image/jpeg")), "Photos");
    assert_eq!(document_category("photo.jpg", None), "Photos");
    assert_eq!(document_category("clip.mp4", None), "Videos");
    assert_eq!(document_category("track.mp3", None), "Music");
    assert_eq!(document_category("installer.exe", None), "Programs");
    assert_eq!(document_category("backup.zip", None), "Archives");
    assert_eq!(
        document_category("guide.pdf", Some("application/pdf")),
        "Documents"
    );
    assert_eq!(document_category("blob.data", None), "Other");
    assert_eq!(safe_remote_file_name("..\\outside.exe", 42), "outside.exe");
    assert_eq!(safe_remote_file_name("../", 42), "file-42");
}

#[test]
fn duplicate_remote_file_names_get_stable_message_id_suffixes() {
    let documents = [
        ChatDocument {
            message_id: 3,
            name: "report.pdf".into(),
            size: 1,
            mime_type: Some("application/pdf".into()),
            telefs_owned: false,
        },
        ChatDocument {
            message_id: 2,
            name: "report.pdf".into(),
            size: 1,
            mime_type: Some("application/pdf".into()),
            telefs_owned: false,
        },
        ChatDocument {
            message_id: 4,
            name: "report (3).pdf".into(),
            size: 1,
            mime_type: Some("application/pdf".into()),
            telefs_owned: false,
        },
    ];

    let (_, files) = remote_tree_entries(-1001, &documents);
    let paths: std::collections::BTreeSet<_> = files.into_iter().map(|file| file.path).collect();
    assert_eq!(paths.len(), 3);
    assert!(paths.contains("Documents/report (3).pdf"));
    assert!(paths.contains("Documents/report (2).pdf"));
    assert!(!paths.contains("Documents/report.pdf"));
}

#[test]
fn build_suffix_is_part_of_the_displayed_agent_version() {
    assert_eq!(agent_version_with_suffix("1.0.0", "r"), "1.0.0-r");
    assert_eq!(agent_version_with_suffix("1.0.0", "s"), "1.0.0-s");
}

#[test]
fn upload_diagnostics_count_only_parts_waiting_to_start() {
    let files = [
        CoreUploadFileProgress {
            node: 1,
            publication_id: [1; 16],
            path: "/private/a".into(),
            name: "a".into(),
            size: 10,
            part_size_bytes: 1,
            total_parts: 10,
            confirmed_parts: 3,
            in_flight_parts: 2,
            started_at_ms: Some(1),
            finished_at_ms: None,
            bytes_sent: 5,
            state: CoreUploadFileState::Sending,
            retries: 0,
        },
        CoreUploadFileProgress {
            node: 2,
            publication_id: [2; 16],
            path: "/private/b".into(),
            name: "b".into(),
            size: 4,
            part_size_bytes: 1,
            total_parts: 4,
            confirmed_parts: 0,
            in_flight_parts: 0,
            started_at_ms: None,
            finished_at_ms: None,
            bytes_sent: 0,
            state: CoreUploadFileState::Queued,
            retries: 0,
        },
        CoreUploadFileProgress {
            node: 3,
            publication_id: [3; 16],
            path: "/private/c".into(),
            name: "c".into(),
            size: 5,
            part_size_bytes: 1,
            total_parts: 5,
            confirmed_parts: 5,
            in_flight_parts: 0,
            started_at_ms: None,
            finished_at_ms: Some(2),
            bytes_sent: 5,
            state: CoreUploadFileState::Confirmed,
            retries: 0,
        },
    ];

    assert_eq!(queued_upload_parts(&files), 9);
}

#[test]
fn upload_diagnostics_rate_uses_confirmed_bytes_over_the_sample_interval() {
    assert_eq!(
        confirmed_upload_mb_s(25_000_000, Duration::from_secs(5)),
        5.0
    );
    assert_eq!(confirmed_upload_mb_s(10, Duration::ZERO), 0.0);
}

#[test]
fn a_qr_sign_in_stopped_on_purpose_shows_no_failure() {
    // Switching to the phone tab cancels the QR run; that is not a failure.
    assert_eq!(qr_failure_notice(&AuthError::Cancelled), None);
}

#[test]
fn a_real_qr_failure_is_still_reported() {
    assert_eq!(
        qr_failure_notice(&AuthError::QrTimeout).as_deref(),
        Some("QR login: the QR code was not scanned in time")
    );
}

#[test]
fn write_mode_requests_that_race_leave_the_saved_preference_and_the_budget_agreeing() {
    let settings = Mutex::new(WriteSettings {
        mode: WriteMode::SaveSsd,
        buffer_limit_mb: 1024,
        upload_part_size_mb: DEFAULT_UPLOAD_PART_SIZE_MB,
    });
    let budget = RamBudget::new(1024 << 20);
    let (paused_tx, paused_rx) = std::sync::mpsc::channel();
    let (resume_tx, resume_rx) = std::sync::mpsc::channel::<()>();
    std::thread::scope(|scope| {
        let first = scope.spawn(|| {
            // the first request stops after it saves its preference, before it sizes the budget
            WRITE_MODE_GAP.with(|gap| {
                *gap.borrow_mut() = Some(Box::new(move || {
                    paused_tx.send(()).unwrap();
                    resume_rx.recv().unwrap();
                }));
            });
            store_write_mode(&settings, &budget, WriteMode::SaveSsd, 512, 64);
        });
        paused_rx.recv().unwrap();
        // a second request runs meanwhile: it finishes now, or waits until the first is done
        let second =
            scope.spawn(|| store_write_mode(&settings, &budget, WriteMode::SaveSsd, 2048, 128));
        let deadline = Instant::now() + Duration::from_secs(2);
        while !second.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        resume_tx.send(()).unwrap();
        first.join().unwrap();
        second.join().unwrap();
    });
    let saved = *lock(&settings);
    assert_eq!(
        budget.limit(),
        u64::from(saved.buffer_limit_mb) << 20,
        "the budget follows the preference that was saved last"
    );
    assert_eq!(saved.upload_part_size_mb, 128);
}

#[test]
fn imported_names_are_valid_catalog_components_with_their_suffixes() {
    use telefs_core::path::validate_component;
    for title in [
        "a".repeat(300),
        "\u{1f4c1}".repeat(240),
        format!("{}. tail", "b".repeat(214)),
        "CONIN$".into(),
        "com\u{b9}.txt".into(),
    ] {
        let chat = ImportedChatInfo {
            id: i64::MIN,
            title: title.clone(),
            kind: ChatKind::Group,
        };
        let root = imported_chat_root(&chat);
        let folder = root.strip_prefix("/Canais/").unwrap();
        validate_component(folder).unwrap_or_else(|error| panic!("{title:?}: {error}"));

        // the same name twice: both get a message id suffix
        let document = |message_id| ChatDocument {
            message_id,
            name: title.clone(),
            size: 1,
            mime_type: None,
            telefs_owned: false,
        };
        let (_, files) = remote_tree_entries(1, &[document(i32::MAX - 1), document(i32::MAX)]);
        for file in files {
            let (_, name) = file.path.split_once('/').unwrap();
            validate_component(name).unwrap_or_else(|error| panic!("{title:?}: {error}"));
        }
    }
}

#[test]
fn logout_reset_does_not_replace_cancelled_auth_after_shutdown_closes_gate() {
    let request_gate = std::sync::Arc::new(RequestGate::new());
    let auth_cancellation = std::sync::Mutex::new(tokio_util::sync::CancellationToken::new());
    let reset = AuthCancellationReset {
        auth_cancellation: &auth_cancellation,
        request_gate: &request_gate,
    };

    request_gate.close();
    lock(&auth_cancellation).cancel();
    drop(reset);

    assert!(
        request_gate.enter().is_none(),
        "shutdown admitted a request after closing the gate"
    );
    assert!(
        lock(&auth_cancellation).is_cancelled(),
        "logout reset replaced shutdown cancellation"
    );
}
