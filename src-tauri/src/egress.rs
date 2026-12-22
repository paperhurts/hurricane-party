//! The one door to the internet (D19, D29).
//!
//! The app plays local files and opens no connection of its own at playback
//! time (D11). yt-dlp and ffmpeg download what a person asks for, as programs
//! of their own. The one thing this process fetches is the Cone theme's
//! radar and alerts (#85), on a timer, and every such request goes through
//! [`get`], to a host in [`ALLOWED`]. Nothing else in the crate builds an HTTP
//! client: this function is what a search for one should find.
//!
//! The rule holds for every hop, not only the first (D208). A server may
//! point a request on; each such redirect is asked of [`hop`] before anything
//! is sent to it, and one that leaves the allowed hosts or https fails the
//! request. No hop is told where the request came from, and no answer is
//! read past [`MAX_BODY`].

use std::time::Duration;

/// Where a request may go: NOAA's radar image service and the National
/// Weather Service's API.
pub const ALLOWED: [&str; 2] = ["mapservices.weather.noaa.gov", "api.weather.gov"];

/// `api.weather.gov` refuses a request without a User-Agent (403), and asks
/// for one that names the application and where to reach whoever runs it.
/// The repository is that place; no address of anyone's is in it.
pub const USER_AGENT: &str = "hurricane-party (github.com/paperhurts/hurricane-party)";

/// Whether a URL may be fetched: https, to an allowed host, nothing else.
pub fn allowed(raw: &str) -> Result<url::Url, String> {
    let u = url::Url::parse(raw).map_err(|e| format!("not a URL: {e}"))?;
    if u.scheme() != "https" {
        return Err(format!("{} is not https", u.scheme()));
    }
    match u.host_str() {
        Some(h) if ALLOWED.contains(&h) => Ok(u),
        Some(h) => Err(format!("{h} is not a host this app talks to")),
        None => Err("no host".into()),
    }
}

/// How many redirects one request may follow. A service that tidies a query
/// does it in one; a chain longer than this is a loop.
const MAX_HOPS: usize = 5;

/// What a URL is asked before a request goes to it. In the app that is
/// [`allowed`] and nothing else ([`ours`]). It is a parameter only so that a
/// test can open the same door on the loopback, where `allowed` lets nothing
/// through.
type Rule = fn(&str) -> Result<url::Url, String>;

/// Whether a redirect may be followed: `next` is where the server points,
/// `asked` how many URLs this request has asked already, the first included,
/// and `may` the rule a URL is asked.
///
/// The invariant, with [`allowed`] as the rule and on the first URL: every
/// URL a request is sent to is https on a host in [`ALLOWED`], or the request
/// fails with nothing sent there. A redirect from one allowed host to itself
/// or to the other still works.
fn hop(may: Rule, next: &str, asked: usize) -> Result<(), String> {
    if asked > MAX_HOPS {
        return Err(format!("more than {MAX_HOPS} redirects"));
    }
    may(next).map(|_| ())
}

/// The most one answer may hold, far more than a real one needs: the largest
/// are a state's alerts, each with its text and its outline, and a frame is
/// under three megabytes even stored uncompressed.
const MAX_BODY: usize = 16 * 1024 * 1024;

fn too_large() -> String {
    format!(
        "the weather service's answer is larger than this app reads ({} MB)",
        MAX_BODY / (1024 * 1024)
    )
}

/// Adds a piece of an answer to what has been read. The invariant: `body`
/// never grows past [`MAX_BODY`], whatever the server says its length is and
/// however long it keeps sending.
fn take(body: &mut Vec<u8>, piece: &[u8]) -> Result<(), String> {
    if body.len().saturating_add(piece.len()) > MAX_BODY {
        return Err(too_large());
    }
    body.extend_from_slice(piece);
    Ok(())
}

/// The client every request is sent with, short of `https_only`, which
/// [`strict`] adds: a test asks this one of a server on the loopback, which
/// has no certificate. It follows a redirect only where [`hop`] lets it under
/// `may`, and sends no `Referer`, which would tell the next hop the last
/// one's query, a ZIP code's point among them (D171).
fn door(may: Rule) -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .referer(false)
        .redirect(reqwest::redirect::Policy::custom(move |attempt| {
            // The first URL and every one followed since.
            let asked = attempt.previous().len();
            match hop(may, attempt.url().as_str(), asked) {
                Ok(()) => attempt.follow(),
                Err(why) => attempt.error(why),
            }
        }))
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(30))
}

/// The app's own door: [`door`] under [`allowed`]. This is the one place the
/// app gives the door its rule. [`strict`] builds on it for [`get`], and the
/// test that points a redirect off the allowed hosts asks this same builder,
/// so the rule it sees refuse the redirect is the one written here.
fn ours() -> reqwest::ClientBuilder {
    door(allowed)
}

/// The client [`get`] sends with: the app's own door, and https only, so
/// nothing is asked in clear text whatever a rule let through.
///
/// No test follows a redirect through this builder itself: `https_only`
/// refuses a server on the loopback, which has no certificate, before a
/// redirect is judged. That it stands on [`ours`] is held by this line, and
/// by the build as far as this: with another door written here in its place,
/// `ours` is used by the tests alone, and an unused function is an error.
fn strict() -> reqwest::ClientBuilder {
    ours().https_only(true)
}

/// One GET and its body, through `client`.
async fn fetch(client: &reqwest::Client, u: url::Url) -> Result<Vec<u8>, String> {
    let mut res = client
        .get(u)
        .header(
            "Accept",
            "application/geo+json, application/json, image/png",
        )
        .send()
        .await
        .map_err(|e| match std::error::Error::source(&e) {
            // A redirect this app does not follow: say why, which reqwest's
            // own words leave out.
            Some(why) if e.is_redirect() => {
                format!("the weather service pointed the request elsewhere: {why}")
            }
            _ => format!("could not reach the weather service: {e}"),
        })?
        .error_for_status()
        .map_err(|e| format!("the weather service refused: {e}"))?;
    // A length the server states is refused before the body is read; one
    // it does not state is counted as the pieces arrive.
    if res.content_length().is_some_and(|n| n > MAX_BODY as u64) {
        return Err(too_large());
    }
    let mut body = Vec::new();
    while let Some(piece) = res
        .chunk()
        .await
        .map_err(|e| format!("the weather service's answer broke off: {e}"))?
    {
        take(&mut body, &piece)?;
    }
    Ok(body)
}

/// GET a URL on an allowed host and return its body. A slow or dead
/// connection gives up after half a minute rather than hanging a refresh.
pub async fn get(raw: &str) -> Result<Vec<u8>, String> {
    let u = allowed(raw)?;
    let client = strict()
        .build()
        .map_err(|e| format!("no HTTP client: {e}"))?;
    fetch(&client, u).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn only_https_to_the_weather_services_is_allowed() {
        assert!(allowed("https://api.weather.gov/alerts/active?area=FL").is_ok());
        assert!(allowed("https://mapservices.weather.noaa.gov/eventdriven/rest").is_ok());
        assert!(allowed("http://api.weather.gov/alerts").is_err());
        assert!(allowed("https://example.com/").is_err());
        // A lookalike host is not the host.
        assert!(allowed("https://api.weather.gov.example.com/").is_err());
        assert!(allowed("https://user@evil.example/?api.weather.gov").is_err());
        assert!(allowed("file:///C:/Windows").is_err());
        assert!(allowed("not a url").is_err());
    }

    #[test]
    fn a_redirect_is_followed_only_to_an_allowed_host_over_https() {
        // Inside the allowlist a redirect still works: to the same host, a
        // query tidied, or to the other one.
        let tidied = "https://api.weather.gov/alerts/active?point=30.2896,-81.641";
        let other = "https://mapservices.weather.noaa.gov/eventdriven/rest";
        assert!(hop(allowed, tidied, 1).is_ok());
        assert!(hop(allowed, other, 1).is_ok());
        // Out of it, it is refused: another host, a lookalike, an address,
        // and the right host in clear text.
        for next in [
            "https://example.com/alerts/active",
            "https://api.weather.gov.example.com/",
            "https://127.0.0.1/",
            "http://api.weather.gov/alerts/active",
            "http://example.com/",
            "ftp://api.weather.gov/",
        ] {
            assert!(hop(allowed, next, 1).is_err(), "{next}");
        }
        // A chain ends, however allowed each hop is.
        assert!(hop(allowed, tidied, MAX_HOPS).is_ok());
        assert!(hop(allowed, tidied, MAX_HOPS + 1).is_err());
    }

    /// The head of the request a connection brings, up to its blank line.
    async fn head(s: &mut tokio::net::TcpStream) -> String {
        let mut head = Vec::new();
        let mut piece = [0u8; 4096];
        while !head.windows(4).any(|w| w == b"\r\n\r\n") {
            match s.read(&mut piece).await {
                Ok(n) if n > 0 => head.extend_from_slice(&piece[..n]),
                _ => break,
            }
        }
        String::from_utf8_lossy(&head).into_owned()
    }

    /// A server on the loopback: it answers the first request it gets with
    /// `answer`, hangs up, and gives back the head of what it was asked.
    async fn serve(listener: TcpListener, answer: Vec<u8>) -> String {
        let Ok((mut s, _)) = listener.accept().await else {
            return String::new();
        };
        let asked = head(&mut s).await;
        let _ = s.write_all(&answer).await;
        let _ = s.shutdown().await;
        asked
    }

    async fn loopback() -> (TcpListener, String) {
        let l = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let at = format!("http://127.0.0.1:{}/", l.local_addr().unwrap().port());
        (l, at)
    }

    /// An answer that points the request on to `there`.
    fn pointing_to(there: &str) -> Vec<u8> {
        format!(
            "HTTP/1.1 302 Found\r\nLocation: {there}\r\nContent-Length: 0\r\n\
             Connection: close\r\n\r\n"
        )
        .into_bytes()
    }

    /// The app's own door ([`ours`]), which is what `get` sends with less
    /// `https_only`, and with no proxy between it and the loopback. The rule
    /// in it is the app's: none is named here.
    fn client() -> reqwest::Client {
        ours().no_proxy().build().unwrap()
    }

    /// The loopback's own rule, standing in for `allowed` where a redirect
    /// has to be let through: 127.0.0.1 in clear text, and nowhere else.
    fn here(raw: &str) -> Result<url::Url, String> {
        let u = url::Url::parse(raw).map_err(|e| format!("not a URL: {e}"))?;
        match u.host_str() {
            Some("127.0.0.1") => Ok(u),
            _ => Err(format!("{raw} is not on the loopback")),
        }
    }

    /// The same door under that rule: everything `get` sends with but the
    /// rule itself and `https_only`.
    fn client_here() -> reqwest::Client {
        door(here).no_proxy().build().unwrap()
    }

    /// Runs a test's requests, and fails it rather than let it wait on a
    /// connection that is never answered.
    fn within_seconds(run: impl std::future::Future<Output = ()>) {
        tauri::async_runtime::block_on(async {
            tokio::time::timeout(Duration::from_secs(20), run)
                .await
                .expect("the requests finish at once");
        });
    }

    #[test]
    fn a_redirect_off_the_allowlist_fails_the_request_with_nothing_sent_there() {
        // On the app's own door, so it is the app's rule that refuses here.
        // One in `ours` that says yes to any https URL, or to any URL at
        // all, fails this at once with a connection opened.
        within_seconds(async {
            for (scheme, why) in [
                ("https", "is not a host this app talks to"),
                ("http", "is not https"),
            ] {
                let (first, start) = loopback().await;
                let (elsewhere, there) = loopback().await;
                let there = there.replacen("http", scheme, 1);
                tauri::async_runtime::spawn(serve(first, pointing_to(&there)));
                // Whichever comes first: the request's end, or a connection
                // where the redirect pointed, which nothing may open.
                let client = client();
                let got = tokio::select! {
                    got = fetch(&client, url::Url::parse(&start).unwrap()) => got,
                    _ = elsewhere.accept() => panic!("a connection was opened to {there}"),
                };
                let e = got.expect_err("a redirect off the allowlist is an error, not an answer");
                assert!(e.contains("pointed the request elsewhere"), "{e}");
                assert!(e.contains(why), "{e}");
                let later = tokio::time::timeout(Duration::from_millis(200), elsewhere.accept());
                assert!(later.await.is_err(), "nor is one on its way to {there}");
            }
        });
    }

    #[test]
    fn a_redirect_the_rule_allows_is_followed_and_not_told_where_it_came_from() {
        // The rule's yes, at the client: the answer is the second server's,
        // not the first one's 302 handed back. And the second is not told
        // the first URL, whose query is what a `Referer` would give away.
        within_seconds(async {
            let (first, start) = loopback().await;
            let (second, there) = loopback().await;
            let start = format!("{start}alerts/active?point=30.2896,-81.641");
            tauri::async_runtime::spawn(serve(first, pointing_to(&format!("{there}tidied"))));
            let second = tauri::async_runtime::spawn(serve(
                second,
                b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{\"features\":[]}".to_vec(),
            ));
            let body = fetch(&client_here(), url::Url::parse(&start).unwrap()).await;
            assert_eq!(body.as_deref(), Ok(&b"{\"features\":[]}"[..]));
            let asked = second.await.unwrap().to_ascii_lowercase();
            assert!(asked.starts_with("get /tidied "), "{asked}");
            assert!(asked.contains("user-agent: hurricane-party"), "{asked}");
            assert!(!asked.contains("referer"), "{asked}");
            assert!(!asked.contains("30.2896"), "{asked}");
        });
    }

    #[test]
    fn a_chain_of_redirects_the_rule_allows_fails_at_the_sixth() {
        // The count, at the client: a server that points every request back
        // at itself is asked the first URL and five more, and no seventh.
        within_seconds(async {
            let (listener, start) = loopback().await;
            let asked = std::cell::Cell::new(0usize);
            // It answers in full once the chain has run past its end, so a
            // chain that is not cut fails here at once with an answer.
            let server = async {
                for n in 1..=MAX_HOPS + 3 {
                    let (mut s, _) = listener.accept().await.unwrap();
                    asked.set(n);
                    let _ = head(&mut s).await;
                    let answer = if n > MAX_HOPS + 1 {
                        b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\npast the end".to_vec()
                    } else {
                        pointing_to(&format!("{start}again/{n}"))
                    };
                    let _ = s.write_all(&answer).await;
                    let _ = s.shutdown().await;
                }
            };
            let client = client_here();
            let got = tokio::select! {
                got = fetch(&client, url::Url::parse(&start).unwrap()) => got,
                () = server => panic!("the chain ran on for {} requests", asked.get()),
            };
            let e = got
                .map(|body| body.len())
                .expect_err("a sixth redirect is an error, not an answer");
            assert!(e.contains("pointed the request elsewhere"), "{e}");
            assert!(e.contains("more than 5 redirects"), "{e}");
            assert_eq!(asked.get(), MAX_HOPS + 1, "the first URL and five more");
        });
    }

    #[test]
    fn the_client_get_sends_with_asks_nothing_in_clear_text() {
        // `allowed` and `hop` already refuse clear text. This is the client
        // refusing it too, before a connection is opened, were either to
        // let one through.
        within_seconds(async {
            let (listener, at) = loopback().await;
            let client = strict().no_proxy().build().unwrap();
            let got = tokio::select! {
                got = fetch(&client, url::Url::parse(&at).unwrap()) => got,
                _ = listener.accept() => panic!("a connection was opened in clear text"),
            };
            got.map(|body| body.len())
                .expect_err("clear text is an error, not an answer");
            let later = tokio::time::timeout(Duration::from_millis(200), listener.accept());
            assert!(later.await.is_err(), "nor is one on its way");
        });
    }

    #[test]
    fn an_answer_is_read_no_further_than_the_cap() {
        // The rule: what is read never passes the cap, and a refusal adds
        // nothing.
        let mut body = vec![0u8; MAX_BODY - 1];
        assert!(take(&mut body, &[0]).is_ok());
        assert!(take(&mut body, &[0]).is_err());
        assert!(take(&mut body, &[]).is_ok());
        assert_eq!(body.len(), MAX_BODY);
        drop(body);
        // And the client keeps to it. A server that says it will send more
        // is refused on its word, the body unread: this one says so, sends
        // three bytes and hangs up, which read would be an answer cut short.
        within_seconds(async {
            let (listener, at) = loopback().await;
            let answer = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\nabc",
                MAX_BODY + 1
            );
            tauri::async_runtime::spawn(serve(listener, answer.into_bytes()));
            let e = fetch(&client(), url::Url::parse(&at).unwrap())
                .await
                .expect_err("an answer that says it is past the cap is refused");
            assert!(e.contains("larger than this app reads"), "{e}");
            // One that gives no length and keeps sending is cut off at the
            // cap. Only its length is kept for the failure's words: a body
            // read whole would be printed whole, sixteen million bytes of it.
            let (listener, at) = loopback().await;
            let mut answer = b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n".to_vec();
            answer.resize(answer.len() + MAX_BODY + 1, b'x');
            tauri::async_runtime::spawn(serve(listener, answer));
            let e = fetch(&client(), url::Url::parse(&at).unwrap())
                .await
                .map(|body| body.len())
                .expect_err("an answer that runs past the cap is refused");
            assert!(e.contains("larger than this app reads"), "{e}");
            // An answer under it comes back whole, so the refusals above are
            // the cap's and not the loopback's.
            let (listener, at) = loopback().await;
            let answer = b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{\"features\":[]}";
            tauri::async_runtime::spawn(serve(listener, answer.to_vec()));
            let body = fetch(&client(), url::Url::parse(&at).unwrap()).await;
            assert_eq!(body.as_deref(), Ok(&b"{\"features\":[]}"[..]));
        });
    }
}
