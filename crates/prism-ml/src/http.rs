use crate::{MlError, Result};
use std::time::Duration;

#[derive(Clone, Copy, Debug)]
pub(crate) struct HttpTimeouts {
    pub(crate) connect: Duration,
    pub(crate) read: Duration,
}

impl HttpTimeouts {
    pub(crate) const FOR_EVERY_CALL: Self = Self {
        connect: Duration::from_secs(15),
        read: Duration::from_secs(30),
    };
}

pub(crate) type Response = ureq::http::Response<ureq::Body>;

pub(crate) fn get(url: &str) -> Result<Response> {
    get_within(url, HttpTimeouts::FOR_EVERY_CALL)
}

pub(crate) fn get_within(url: &str, timeouts: HttpTimeouts) -> Result<Response> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_connect(Some(timeouts.connect))
        .timeout_recv_response(Some(timeouts.read))
        .timeout_per_read(Some(timeouts.read))
        .build()
        .into();
    agent
        .get(url)
        .call()
        .map_err(|e| MlError::Http(e.to_string()))
}

pub(crate) fn read_whole(resp: &mut Response, limit: u64) -> Result<Vec<u8>> {
    resp.body_mut()
        .with_config()
        .limit(limit)
        .read_to_vec()
        .map_err(|e| MlError::Http(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn a_server_that_answers_nothing_fails_the_call_after_the_read_timeout() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let silent = std::thread::spawn(move || {
            let (connection, _) = listener.accept().unwrap();
            std::thread::sleep(Duration::from_secs(1));
            drop(connection);
        });
        let timeouts = HttpTimeouts {
            connect: Duration::from_millis(500),
            read: Duration::from_millis(300),
        };
        let started = Instant::now();
        let answer = get_within(&url, timeouts);
        assert!(matches!(answer, Err(MlError::Http(_))), "{answer:?}");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "it gave up after {:?}",
            started.elapsed()
        );
        silent.join().unwrap();
    }

    #[test]
    fn every_http_call_goes_through_this_module() {
        let sources = [
            ("catalog.rs", include_str!("catalog.rs")),
            ("store.rs", include_str!("store.rs")),
            ("bench.rs", include_str!("bench.rs")),
            ("litert.rs", include_str!("litert.rs")),
            ("manifest.rs", include_str!("manifest.rs")),
            ("image.rs", include_str!("image.rs")),
            ("lib.rs", include_str!("lib.rs")),
            ("runtime.rs", include_str!("runtime.rs")),
        ];
        for (file, source) in sources {
            assert!(
                !source.contains(concat!("ureq", "::")),
                "{file} calls ureq without the named timeouts"
            );
        }
    }
}
