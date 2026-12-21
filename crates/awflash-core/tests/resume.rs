use awflash_core::{flash::download_into, progress::new_cancel};
use sha2::{Digest, Sha256};
use std::{
    io::{Read, Seek, Write},
    net::TcpListener,
};
#[test]
fn authenticated_resume_restart_and_rejection() {
    for (response, ok) in [
        (
            "206 Partial Content\r\nContent-Range: bytes 3-5/6\r\nContent-Length: 3\r\n\r\ndef",
            true,
        ),
        ("200 OK\r\nContent-Length: 6\r\n\r\nabcdef", true),
        (
            "206 Partial Content\r\nContent-Range: bytes 2-4/6\r\nContent-Length: 3\r\n\r\ndef",
            false,
        ),
        (
            "206 Partial Content\r\nContent-Range: bytes 3-5/6\r\nContent-Length: 3\r\n\r\nxxx",
            false,
        ),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/image", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut byte = [0];
            while !request.ends_with(b"\r\n\r\n") {
                stream.read_exact(&mut byte).unwrap();
                request.push(byte[0]);
            }
            assert!(String::from_utf8_lossy(&request)
                .to_lowercase()
                .contains("range: bytes=3-"));
            write!(stream, "HTTP/1.1 {response}").unwrap();
        });
        let mut f = tempfile::tempfile().unwrap();
        f.write_all(b"abc").unwrap();
        let hash = format!("{:x}", Sha256::digest(b"abcdef"));
        let result = download_into(&url, &mut f, 6, Some(&hash), &mut |_| {}, &new_cancel());
        server.join().unwrap();
        assert_eq!(result.is_ok(), ok, "{result:?}");
        if ok {
            f.rewind().unwrap();
            let mut out = Vec::new();
            f.read_to_end(&mut out).unwrap();
            assert_eq!(out, b"abcdef");
        } else {
            assert_eq!(f.metadata().unwrap().len(), 0, "retry must start fresh");
        }
    }
}
