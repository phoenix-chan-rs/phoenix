//! Where a thread tab's posts come from (Step 4.4): 4chan, or a FoolFuuka archive when the
//! thread 404s (XT "404 Redirect", `ThreadView.open` / `loadFromArchive` in `src/thread.ts`).
//!
//! [`LoadMachine`] is the pure state machine (live → archive on 404, or archive first for
//! "Archive ▸ Post"); [`run_load`] drives it against a [`ThreadFetcher`] — `AppCore` in the
//! app, a mock in tests.

use app_core::service::ThreadPayload;

/// How a tab asks for its thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchivePolicy {
    /// 4chan first; on a 404 the archive when `redirect` (XT "404 Redirect", or forced by
    /// an archive link).
    OnNotFound { redirect: bool },
    /// The archive's copy first (Post menu "Archive ▸ Post"), 4chan when the archive has
    /// no copy.
    ArchiveFirst,
}

/// The next fetch the machine wants, or its result.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)] // short-lived, returned once per fetch
pub enum LoadStep {
    FetchLive,
    FetchArchive,
    Done(LoadOutcome),
}

/// How a load ended.
#[derive(Debug, Clone, PartialEq)]
pub enum LoadOutcome {
    /// The thread from 4chan; `archive_error` is set when an archive-first load fell back.
    Live {
        payload: ThreadPayload,
        archive_error: Option<String>,
    },
    /// The archive's copy (read-only); `live_not_found` when 4chan answered 404.
    Archived {
        payload: ThreadPayload,
        live_not_found: bool,
    },
    /// 404 on 4chan and no archive copy (`archive_error`: why, `None` = not tried).
    NotFound { archive_error: Option<String> },
    /// Any other failure.
    Failed(String),
}

/// Whether an error string from `AppCore::get_thread` is a 404.
pub fn is_not_found(e: &str) -> bool {
    e.starts_with("404") || e.to_ascii_lowercase().contains("not found")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadMachine {
    policy: ArchivePolicy,
    live_error: Option<String>,
    archive_error: Option<String>,
}

impl LoadMachine {
    pub fn new(policy: ArchivePolicy) -> (Self, LoadStep) {
        let m = Self {
            policy,
            live_error: None,
            archive_error: None,
        };
        let first = match policy {
            ArchivePolicy::OnNotFound { .. } => LoadStep::FetchLive,
            ArchivePolicy::ArchiveFirst => LoadStep::FetchArchive,
        };
        (m, first)
    }

    pub fn on_live(&mut self, r: Result<ThreadPayload, String>) -> LoadStep {
        match r {
            Ok(payload) if !payload.posts.is_empty() => LoadStep::Done(LoadOutcome::Live {
                payload,
                archive_error: self.archive_error.clone(),
            }),
            Ok(_) => self.live_failed("404 the thread has no posts".to_owned()),
            Err(e) => self.live_failed(e),
        }
    }

    fn live_failed(&mut self, e: String) -> LoadStep {
        let not_found = is_not_found(&e);
        self.live_error = Some(e.clone());
        match self.policy {
            ArchivePolicy::OnNotFound { redirect: true } if not_found => LoadStep::FetchArchive,
            ArchivePolicy::OnNotFound { .. } if not_found => {
                LoadStep::Done(LoadOutcome::NotFound {
                    archive_error: None,
                })
            }
            ArchivePolicy::ArchiveFirst if not_found => LoadStep::Done(LoadOutcome::NotFound {
                archive_error: self.archive_error.clone(),
            }),
            _ => LoadStep::Done(LoadOutcome::Failed(e)),
        }
    }

    pub fn on_archive(&mut self, r: Result<ThreadPayload, String>) -> LoadStep {
        let r = r.and_then(|p| {
            if p.posts.is_empty() {
                Err("the archive returned no posts for this thread".to_owned())
            } else {
                Ok(p)
            }
        });
        match (r, self.policy) {
            (Ok(payload), _) => LoadStep::Done(LoadOutcome::Archived {
                payload,
                live_not_found: self.live_error.as_deref().is_some_and(is_not_found),
            }),
            (Err(e), ArchivePolicy::ArchiveFirst) if self.live_error.is_none() => {
                self.archive_error = Some(e);
                LoadStep::FetchLive
            }
            (Err(e), _) => LoadStep::Done(LoadOutcome::NotFound {
                archive_error: Some(e),
            }),
        }
    }
}

/// The two fetches a load needs.
pub trait ThreadFetcher {
    fn live(
        &self,
        board: &str,
        thread_no: u64,
        force: bool,
    ) -> impl std::future::Future<Output = Result<ThreadPayload, String>> + Send;
    fn archive(
        &self,
        board: &str,
        thread_no: u64,
    ) -> impl std::future::Future<Output = Result<ThreadPayload, String>> + Send;
}

/// `AppCore` (chan-api cache + rate limiter, FoolFuuka list) as the fetcher.
pub struct CoreFetcher(pub app_core::AppCore);

impl ThreadFetcher for CoreFetcher {
    fn live(
        &self,
        board: &str,
        thread_no: u64,
        force: bool,
    ) -> impl std::future::Future<Output = Result<ThreadPayload, String>> + Send {
        let core = self.0.clone();
        let board = board.to_owned();
        async move { core.get_thread(board, thread_no, force, None).await }
    }

    fn archive(
        &self,
        board: &str,
        thread_no: u64,
    ) -> impl std::future::Future<Output = Result<ThreadPayload, String>> + Send {
        let board = board.to_owned();
        async move { app_core::service::fetch_archived_thread(board, thread_no).await }
    }
}

/// Runs a load to its end.
pub async fn run_load<F: ThreadFetcher>(
    fetcher: &F,
    board: &str,
    thread_no: u64,
    force: bool,
    policy: ArchivePolicy,
) -> LoadOutcome {
    let (mut m, mut step) = LoadMachine::new(policy);
    loop {
        step = match step {
            LoadStep::FetchLive => m.on_live(fetcher.live(board, thread_no, force).await),
            LoadStep::FetchArchive => m.on_archive(fetcher.archive(board, thread_no).await),
            LoadStep::Done(outcome) => return outcome,
        };
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use chan_api::Post;

    use super::*;

    fn payload(nos: &[u64], archive: Option<&str>) -> ThreadPayload {
        let posts: Vec<Post> = nos
            .iter()
            .map(|&no| Post {
                no,
                resto: if no == nos[0] { 0 } else { nos[0] },
                ..Post::default()
            })
            .collect();
        ThreadPayload {
            board: "g".into(),
            thread_no: nos.first().copied().unwrap_or(0),
            posts: Arc::new(posts),
            not_modified: false,
            last_modified: None,
            fetched_at: 1,
            op_meta: None,
            present_post_nos: None,
            archive_name: archive.map(str::to_owned),
        }
    }

    /// Scripted fetcher counting calls.
    struct Mock {
        live: Result<ThreadPayload, String>,
        archive: Result<ThreadPayload, String>,
        live_calls: AtomicUsize,
        archive_calls: AtomicUsize,
    }

    impl Mock {
        fn new(
            live: Result<ThreadPayload, String>,
            archive: Result<ThreadPayload, String>,
        ) -> Self {
            Self {
                live,
                archive,
                live_calls: AtomicUsize::new(0),
                archive_calls: AtomicUsize::new(0),
            }
        }
        fn calls(&self) -> (usize, usize) {
            (
                self.live_calls.load(Ordering::SeqCst),
                self.archive_calls.load(Ordering::SeqCst),
            )
        }
    }

    impl ThreadFetcher for Mock {
        fn live(
            &self,
            _: &str,
            _: u64,
            _: bool,
        ) -> impl std::future::Future<Output = Result<ThreadPayload, String>> + Send {
            self.live_calls.fetch_add(1, Ordering::SeqCst);
            let r = self.live.clone();
            async move { r }
        }
        fn archive(
            &self,
            _: &str,
            _: u64,
        ) -> impl std::future::Future<Output = Result<ThreadPayload, String>> + Send {
            self.archive_calls.fetch_add(1, Ordering::SeqCst);
            let r = self.archive.clone();
            async move { r }
        }
    }

    fn run(m: &Mock, policy: ArchivePolicy) -> LoadOutcome {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(run_load(m, "g", 100, false, policy))
    }

    const REDIRECT: ArchivePolicy = ArchivePolicy::OnNotFound { redirect: true };
    const NO_REDIRECT: ArchivePolicy = ArchivePolicy::OnNotFound { redirect: false };
    const NOT_FOUND: &str = "404 resource not found: https://a.4cdn.org/g/thread/100.json";

    #[test]
    fn live_thread_never_touches_the_archive() {
        let m = Mock::new(Ok(payload(&[100, 101], None)), Err("unused".into()));
        assert!(matches!(
            run(&m, REDIRECT),
            LoadOutcome::Live {
                archive_error: None,
                ..
            }
        ));
        assert_eq!(m.calls(), (1, 0));
    }

    #[test]
    fn a_404_loads_the_archive_copy_when_redirect_is_on() {
        let m = Mock::new(
            Err(NOT_FOUND.into()),
            Ok(payload(&[100, 101, 102], Some("desuarchive"))),
        );
        match run(&m, REDIRECT) {
            LoadOutcome::Archived {
                payload,
                live_not_found,
            } => {
                assert!(live_not_found);
                assert_eq!(payload.posts.len(), 3);
                assert_eq!(payload.archive_name.as_deref(), Some("desuarchive"));
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(m.calls(), (1, 1));

        // 404 Redirect off: the not-found panel (with a manual "Load from archive")
        let m = Mock::new(Err(NOT_FOUND.into()), Ok(payload(&[100], Some("x"))));
        assert_eq!(
            run(&m, NO_REDIRECT),
            LoadOutcome::NotFound {
                archive_error: None
            }
        );
        assert_eq!(m.calls(), (1, 0));
    }

    #[test]
    fn archive_misses_and_other_errors() {
        // 404 and not archived either
        let m = Mock::new(
            Err(NOT_FOUND.into()),
            Err("thread not found in any archive".into()),
        );
        assert_eq!(
            run(&m, REDIRECT),
            LoadOutcome::NotFound {
                archive_error: Some("thread not found in any archive".into())
            }
        );
        // an empty archive answer counts as a miss
        let m = Mock::new(Err(NOT_FOUND.into()), Ok(payload(&[], Some("x"))));
        assert!(matches!(
            run(&m, REDIRECT),
            LoadOutcome::NotFound {
                archive_error: Some(_)
            }
        ));
        // network errors are not 404s: no archive lookup
        let m = Mock::new(
            Err("error sending request".into()),
            Ok(payload(&[100], Some("x"))),
        );
        assert_eq!(
            run(&m, REDIRECT),
            LoadOutcome::Failed("error sending request".into())
        );
        assert_eq!(m.calls(), (1, 0));
    }

    #[test]
    fn archive_first_falls_back_to_4chan() {
        let m = Mock::new(
            Ok(payload(&[100, 101], None)),
            Ok(payload(&[100], Some("arch"))),
        );
        assert!(matches!(
            run(&m, ArchivePolicy::ArchiveFirst),
            LoadOutcome::Archived {
                live_not_found: false,
                ..
            }
        ));
        assert_eq!(m.calls(), (0, 1));

        let m = Mock::new(Ok(payload(&[100, 101], None)), Err("not archived".into()));
        match run(&m, ArchivePolicy::ArchiveFirst) {
            LoadOutcome::Live { archive_error, .. } => {
                assert_eq!(archive_error.as_deref(), Some("not archived"))
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(m.calls(), (1, 1));

        // neither has it
        let m = Mock::new(Err(NOT_FOUND.into()), Err("not archived".into()));
        assert_eq!(
            run(&m, ArchivePolicy::ArchiveFirst),
            LoadOutcome::NotFound {
                archive_error: Some("not archived".into())
            }
        );
        assert_eq!(m.calls(), (1, 1), "no loop between the two");
    }

    #[test]
    fn not_found_detection() {
        assert!(is_not_found(NOT_FOUND));
        assert!(is_not_found("Thread not found"));
        assert!(!is_not_found("HTTP 500"));
    }
}
