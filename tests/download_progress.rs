use std::num::NonZeroU64;
use std::sync::{Arc, Mutex};

use httpmock::{Method::GET, MockServer};
use lpcli::{client::LaunchpadClient, download::MilestoneProgress};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// Drain HTTP request headers until `\r\n\r\n` (or EOF) so writing a reply
/// and closing the socket never triggers a TCP RST on unread request bytes.
async fn read_http_request_headers(stream: &mut TcpStream) {
    let mut buf = [0u8; 4096];
    let mut read = 0;
    while read < buf.len() {
        let n = stream.read(&mut buf[read..]).await.unwrap();
        if n == 0 {
            break;
        }
        read += n;
        if buf[..read].windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
    }
}

#[tokio::test]
async fn milestone_progress_works_with_the_authenticated_download_method_in_a_task() {
    let server = MockServer::start_async().await;
    let response = server
        .mock_async(|when, then| {
            when.method(GET).path("/file");
            then.status(200).body(b"contents");
        })
        .await;
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("file");
    let url = format!("{}/file", server.base_url());
    let client = LaunchpadClient::anonymous().with_base_url(server.base_url());

    let reports = tokio::spawn(async move {
        let mut reports = Vec::new();
        let mut progress = MilestoneProgress::new(NonZeroU64::MAX, |bytes, total| {
            reports.push((bytes, total));
        });
        let bytes = client
            .download_to_file_with_progress(&url, &dest, progress.callback())
            .await
            .unwrap();
        progress.finish(bytes);
        reports
    })
    .await
    .unwrap();

    assert_eq!(reports, [(8, Some(8))]);
    assert_eq!(std::fs::read(dir.path().join("file")).unwrap(), b"contents");
    response.assert_async().await;
}

#[tokio::test]
async fn milestone_progress_reports_chunked_and_empty_public_downloads() {
    // Serve a raw `Transfer-Encoding: chunked` response without Content-Length
    // via TcpListener so the test exercises unknown-total streaming directly.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let chunked_addr = listener.local_addr().unwrap();
    let chunked_task = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        read_http_request_headers(&mut stream).await;
        stream
            .write_all(
                b"HTTP/1.1 200 OK\r\n\
                  Transfer-Encoding: chunked\r\n\
                  Connection: close\r\n\r\n\
                  8\r\ncontents\r\n0\r\n\r\n",
            )
            .await
            .unwrap();
        stream.flush().await.unwrap();
        stream.shutdown().await.unwrap();
    });

    let server = MockServer::start_async().await;
    let empty = server
        .mock_async(|when, then| {
            when.method(GET).path("/empty");
            then.status(200).body(b"");
        })
        .await;
    let dir = tempfile::tempdir().unwrap();

    for (name, base_url, expected) in [
        (
            "chunked",
            format!("http://{chunked_addr}"),
            b"contents".as_slice(),
        ),
        ("empty", server.base_url(), b"".as_slice()),
    ] {
        let client = LaunchpadClient::anonymous().with_base_url(&base_url);
        let dest = dir.path().join(name);
        let mut reports = Vec::new();
        let mut progress = MilestoneProgress::new(NonZeroU64::MAX, |bytes, total| {
            reports.push((bytes, total));
        });
        let bytes = client
            .download_public_to_file_with_progress(
                &format!("{base_url}/{name}"),
                &dest,
                progress.callback(),
            )
            .await
            .unwrap();
        progress.finish(bytes);

        assert_eq!(reports, [(expected.len() as u64, None)]);
        assert_eq!(std::fs::read(dest).unwrap(), expected);
    }

    chunked_task.await.unwrap();
    empty.assert_async().await;
}

#[tokio::test]
async fn milestone_progress_emits_intermediate_milestones_and_final_remainder_during_streaming() {
    let server = MockServer::start_async().await;
    let remainder = server
        .mock_async(|when, then| {
            when.method(GET).path("/ten-bytes");
            then.status(200).body(b"0123456789");
        })
        .await;
    let exact = server
        .mock_async(|when, then| {
            when.method(GET).path("/eight-bytes");
            then.status(200).body(b"01234567");
        })
        .await;
    let client = LaunchpadClient::anonymous().with_base_url(server.base_url());
    let dir = tempfile::tempdir().unwrap();

    // 10 bytes with a 4-byte interval: streaming crosses at least one milestone
    // before finish() emits any remaining bytes (or reports 10 directly if a
    // single chunk delivers all 10 bytes).
    let dest = dir.path().join("ten-bytes");
    let reports = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&reports);
    let mut progress = MilestoneProgress::new(NonZeroU64::new(4).unwrap(), move |bytes, total| {
        sink.lock().unwrap().push((bytes, total));
    });
    let bytes = client
        .download_public_to_file_with_progress(
            &format!("{}/ten-bytes", server.base_url()),
            &dest,
            progress.callback(),
        )
        .await
        .unwrap();
    assert_eq!(bytes, 10);
    assert!(
        !reports.lock().unwrap().is_empty(),
        "milestone callback should fire during streaming before finish()"
    );
    progress.finish(bytes);

    let recorded = reports.lock().unwrap().clone();
    assert_eq!(recorded.last(), Some(&(10, Some(10))));
    assert!(recorded.windows(2).all(|w| w[0].0 < w[1].0), "{recorded:?}");
    assert_eq!(std::fs::read(&dest).unwrap(), b"0123456789");

    // 8 bytes with a 4-byte interval: exact multiple must not be duplicated by finish().
    let dest = dir.path().join("eight-bytes");
    let exact_reports = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&exact_reports);
    let mut progress = MilestoneProgress::new(NonZeroU64::new(4).unwrap(), move |bytes, total| {
        sink.lock().unwrap().push((bytes, total));
    });
    let bytes = client
        .download_public_to_file_with_progress(
            &format!("{}/eight-bytes", server.base_url()),
            &dest,
            progress.callback(),
        )
        .await
        .unwrap();
    assert_eq!(bytes, 8);
    let count_before_finish = exact_reports.lock().unwrap().len();
    assert!(count_before_finish >= 1);
    progress.finish(bytes);

    let recorded = exact_reports.lock().unwrap().clone();
    assert_eq!(recorded.len(), count_before_finish);
    assert_eq!(recorded.last(), Some(&(8, Some(8))));
    assert_eq!(std::fs::read(&dest).unwrap(), b"01234567");

    remainder.assert_async().await;
    exact.assert_async().await;
}

#[tokio::test]
async fn milestone_progress_retry_after_truncated_download_resets_stale_state() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    // Serve three sequential responses:
    // 1. Truncated 200 OK (advertises Content-Length: 100, closes after 10 bytes)
    // 2. Complete 6-byte 200 OK (smaller than attempt 1's 10 bytes)
    // 3. Empty 0-byte 200 OK
    let server = tokio::spawn(async move {
        let responses: &[&[u8]] = &[
            b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\n0123456789",
            b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\nabcdef",
            b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        ];
        for response in responses {
            let (mut stream, _) = listener.accept().await.unwrap();
            read_http_request_headers(&mut stream).await;
            stream.write_all(response).await.unwrap();
            stream.flush().await.unwrap();
            stream.shutdown().await.unwrap();
        }
    });

    let base_url = format!("http://{addr}");
    let url = format!("{base_url}/artifact");
    let client = LaunchpadClient::anonymous().with_base_url(base_url);
    let dir = tempfile::tempdir().unwrap();

    // Attempt 1 fails mid-stream after crossing a milestone; partial file is
    // removed and finish() is not called.
    let dest = dir.path().join("artifact");
    let reports = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&reports);
    let mut progress = MilestoneProgress::new(NonZeroU64::new(4).unwrap(), move |bytes, total| {
        sink.lock().unwrap().push((bytes, total));
    });
    let err = client
        .download_public_to_file_with_progress(&url, &dest, progress.callback())
        .await
        .unwrap_err();
    assert!(
        !dest.exists(),
        "partial file must be removed on error: {err}"
    );
    assert_eq!(*reports.lock().unwrap(), [(10, Some(100))]);

    // Attempt 2 reuses the same MilestoneProgress for a smaller 6-byte file:
    // state must be reset so the 4-byte milestone fires at 6 bytes.
    let bytes = client
        .download_public_to_file_with_progress(&url, &dest, progress.callback())
        .await
        .unwrap();
    assert_eq!(bytes, 6);
    progress.finish(bytes);
    assert_eq!(*reports.lock().unwrap(), [(10, Some(100)), (6, Some(6))]);
    assert_eq!(std::fs::read(&dest).unwrap(), b"abcdef");

    // Attempt 3: reusing a MilestoneProgress after a failed non-empty attempt
    // for an empty download must not leak stale total_size into finish(0).
    let empty_dest = dir.path().join("empty");
    let empty_reports = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&empty_reports);
    let mut progress = MilestoneProgress::new(NonZeroU64::new(4).unwrap(), move |bytes, total| {
        sink.lock().unwrap().push((bytes, total));
    });
    {
        let mut stale = progress.callback();
        stale(10, Some(100));
    }
    let bytes = client
        .download_public_to_file_with_progress(&url, &empty_dest, progress.callback())
        .await
        .unwrap();
    assert_eq!(bytes, 0);
    progress.finish(bytes);
    assert_eq!(*empty_reports.lock().unwrap(), [(10, Some(100)), (0, None)]);
    assert_eq!(std::fs::read(&empty_dest).unwrap(), b"");

    server.await.unwrap();
}
