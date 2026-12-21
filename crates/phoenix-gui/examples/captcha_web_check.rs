//! Checks the captcha webview (`phoenix_gui::captcha_web`) outside the app.
//!
//! `cargo run -p phoenix-gui --example captcha_web_check -- <page> <sys origin> <board> <thread> [--post]`
//!
//! Loads `<page>`, asks it for 4chan's captcha frame once and prints what came back. With
//! `--post` (only ever against a local mock), it then sends a test post through the page and
//! prints the parsed answer; `--delete` then deletes that test post the same way. When Cloudflare shows a check, the webview is shown and the run
//! waits for a person to complete it; nothing is clicked or answered here.

#[cfg(windows)]
fn main() {
    use phoenix_gui::captcha_web::{CaptchaWeb, WebMsg, captcha_url};
    use tao::dpi::LogicalSize;
    use tao::event::{Event, WindowEvent};
    use tao::event_loop::{ControlFlow, EventLoopBuilder};
    use tao::platform::windows::WindowExtWindows;
    use tao::window::WindowBuilder;

    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 4 {
        eprintln!("usage: <page> <sys origin> <board> <thread> [--post]");
        std::process::exit(2);
    }
    let (page, sys, board) = (args[0].clone(), args[1].clone(), args[2].clone());
    let thread: u64 = args[3].parse().unwrap_or(0);
    let delete = args.iter().any(|a| a == "--delete");
    let post = delete || args.iter().any(|a| a == "--post");
    assert!(
        !post || sys.starts_with("http://127.0.0.1"),
        "--post is only for a local mock"
    );

    let event_loop = EventLoopBuilder::<WebMsg>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    let window = WindowBuilder::new()
        .with_title("captcha_web_check")
        .with_inner_size(LogicalSize::new(420.0, 320.0))
        .build(&event_loop)
        .unwrap();
    let data =
        std::env::temp_dir().join(format!("phoenix-captcha-web-check-{}", std::process::id()));
    let mut web = CaptchaWeb::new(window.hwnd(), &data, &sys, &page, move |m| {
        let _ = proxy.send_event(m);
    })
    .unwrap();
    let started = std::time::Instant::now();
    let mut asked = false;
    let mut posted = false;
    event_loop.run(move |event, _, flow| {
        *flow =
            ControlFlow::WaitUntil(std::time::Instant::now() + std::time::Duration::from_secs(1));
        if started.elapsed().as_secs() > 90 {
            println!("TIMEOUT");
            *flow = ControlFlow::Exit;
            return;
        }
        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => *flow = ControlFlow::Exit,
            Event::UserEvent(WebMsg::Ready) => {
                web.on_ready();
                if !asked {
                    asked = true;
                    web.request_captcha(&captcha_url(&sys, &board, Some(thread)));
                }
            }
            Event::UserEvent(WebMsg::Check) => {
                println!("CHECK: Cloudflare shows a check; complete it in the window");
                web.show_at((0.0, 0.0, 420.0, 320.0));
            }
            Event::UserEvent(WebMsg::Error { message }) => {
                println!("ERROR {message}");
                *flow = ControlFlow::Exit;
            }
            Event::UserEvent(WebMsg::Challenge { json }) => {
                web.hide();
                match chan_api::parse_captcha_body(&json) {
                    Ok(ch) => println!(
                        "CHALLENGE challenge={} tasks={} img={} pcd={:?} error={:?}",
                        !ch.challenge.is_empty(),
                        ch.tasks.len(),
                        ch.img.is_some(),
                        ch.pcd,
                        ch.error
                    ),
                    Err(e) => println!("CHALLENGE unreadable: {e}"),
                }
                if post && !posted {
                    posted = true;
                    let req = chan_api::SubmitPostRequest {
                        board: board.clone(),
                        thread_no: Some(thread),
                        comment: "test \"comment\"".into(),
                        t_challenge: Some("abc".into()),
                        t_response: Some("XYZ".into()),
                        ..Default::default()
                    };
                    let (ct, body) = chan_api::ChanClient::new()
                        .unwrap()
                        .post_body(&req)
                        .unwrap();
                    web.post(&format!("{sys}/{board}/post"), &ct, &body, "post");
                } else {
                    *flow = ControlFlow::Exit;
                }
            }
            Event::UserEvent(WebMsg::Post {
                status,
                html,
                error,
                tag,
            }) if tag.starts_with("delete:") => {
                match chan_api::parse_delete_status(status, &html) {
                    Ok(ok) => println!("DELETED {ok:?}"),
                    Err(e) => println!("DELETE FAILED status={status} {e} {error:?}"),
                }
                *flow = ControlFlow::Exit;
            }
            Event::UserEvent(WebMsg::Post {
                status,
                html,
                error,
                ..
            }) if delete => match chan_api::parse_post_status(&board, status, &html) {
                Ok(ok) => {
                    println!("POSTED {ok:?}");
                    let (ct, body) = chan_api::ChanClient::new()
                        .unwrap()
                        .delete_body(ok.post_no, false, "pw");
                    web.post(
                        &format!("{sys}/{board}/imgboard.php"),
                        &ct,
                        &body,
                        "delete:1",
                    );
                }
                Err(e) => {
                    println!("POST FAILED status={status} {e} {error:?}");
                    *flow = ControlFlow::Exit;
                }
            },
            Event::UserEvent(WebMsg::Post {
                status,
                html,
                error,
                ..
            }) => {
                match chan_api::parse_post_status(&board, status, &html) {
                    Ok(ok) => println!("POSTED {ok:?}"),
                    Err(e) => println!("POST FAILED status={status} {e} {error:?}"),
                }
                *flow = ControlFlow::Exit;
            }
            _ => {}
        }
    })
}

#[cfg(not(windows))]
fn main() {}
