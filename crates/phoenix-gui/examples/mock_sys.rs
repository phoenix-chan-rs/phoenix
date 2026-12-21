//! Local `sys.4chan.org` stand-in for trying the native Quick Reply without posting to 4chan.
//!
//! ```text
//! cargo run -p phoenix-gui --example mock_sys            # listens on 127.0.0.1:8787
//! set PHOENIX_POST_ENDPOINT=http://127.0.0.1:8787        # then start phoenix-gui
//! ```
//!
//! Serves synthetic captchas and fake post results (see `phoenix_gui::dev_mock`).

fn main() {
    let addr = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "127.0.0.1:8787".to_owned());
    let mock = phoenix_gui::dev_mock::MockSys::start(&addr).expect("bind mock sys server");
    println!("mock sys.4chan.org listening on {}", mock.base_url);
    println!(
        "start phoenix-gui with PHOENIX_POST_ENDPOINT={}",
        mock.base_url
    );
    let mut seen = 0;
    loop {
        std::thread::sleep(std::time::Duration::from_millis(500));
        let reqs = mock.requests();
        for r in &reqs[seen..] {
            let com = r.fields.get("com").map_or("", String::as_str);
            println!("{} {} {:?} file={:?}", r.method, r.path, com, r.file);
        }
        seen = reqs.len();
    }
}
