//! Attach the virtual terminal identity at the private SmartAdds transport.
use super::RequestSpec;
use std::num::NonZeroU64;

pub(super) fn identify(spec: &mut RequestSpec, body: &mut Vec<u8>, imei: NonZeroU64) {
    if !(spec.server.eq_ignore_ascii_case("www.gt400.com")
        || spec.server.eq_ignore_ascii_case("mygiz.gizmondo.com"))
    {
        return;
    }
    let Some((path, query)) = spec.path.split_once('?') else {
        return;
    };
    if !path.eq_ignore_ascii_case("/smartAdds/SAScheduleDownload") {
        return;
    }
    // The native registration envelope starts with the numeric IMEI as
    // eight little-endian bytes. MyGiz stores the hex of those same bytes.
    let id = format!("{:016x}", imei.get().swap_bytes());
    let parameter = format!("terminalId={id}");
    let mut matched = false;
    let query = query
        .split('&')
        .map(|pair| {
            if pair.starts_with("terminalId=") {
                matched = true;
                parameter.as_str()
            } else {
                pair
            }
        })
        .collect::<Vec<_>>()
        .join("&");
    if !matched {
        return;
    }
    spec.path = format!("{path}?{query}");

    // The FTS shell mirrors the original query ID in its ASCII feedback.
    // Preserve the rest of the firmware packet, including its line endings.
    if !spec.method.eq_ignore_ascii_case("POST") {
        return;
    }
    let marker = b"<UNIT TerminalID=\"";
    let Some(offset) = body
        .windows(marker.len())
        .position(|window| window == marker)
    else {
        return;
    };
    let start = offset + marker.len();
    let Some(length) = body[start..].iter().position(|byte| *byte == b'"') else {
        return;
    };
    if body[start..start + length].iter().all(u8::is_ascii_digit) {
        body.splice(start..start + length, id.bytes());
        spec.headers
            .retain(|(name, _)| !name.eq_ignore_ascii_case("Content-Length"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_terminal_identifies_catalogue_and_feedback_only() {
        let imei = "027134517071326".parse::<NonZeroU64>().unwrap();
        let mut spec = RequestSpec {
            server: "www.gt400.com".into(),
            port: 80,
            secure: false,
            method: "POST".into(),
            path: "/smartAdds/SAScheduleDownload?foo=1&terminalId=0".into(),
            version: "HTTP/1.1".into(),
            user: String::new(),
            password: String::new(),
            headers: vec![("Content-Length".into(), "45".into())],
            flags: 0,
        };
        let mut body = b"<THEME><UNIT TerminalID=\"0\"></UNIT></THEME>\r\n".to_vec();
        identify(&mut spec, &mut body, imei);
        assert_eq!(
            spec.path,
            "/smartAdds/SAScheduleDownload?foo=1&terminalId=de4d40bfad180000"
        );
        assert_eq!(
            body,
            b"<THEME><UNIT TerminalID=\"de4d40bfad180000\"></UNIT></THEME>\r\n"
        );
        assert!(spec.headers.is_empty());

        for (host, target) in [
            (
                "other.example",
                "/smartAdds/SAScheduleDownload?terminalId=0",
            ),
            ("www.gt400.com", "/smartAdds/media/451.wmv?terminalId=0"),
        ] {
            spec.server = host.into();
            spec.path = target.into();
            identify(&mut spec, &mut Vec::new(), imei);
            assert_eq!(spec.path, target);
        }
    }
}
