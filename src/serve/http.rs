//! The HTTP surface: GET only, for this machine's own browser only.
use super::files;
use super::history;
use super::numbers::Numbers;
use super::records::{self, Records};
use super::shown;
use super::snapshot;
use super::task_page;
use super::work_items;
use crate::error::{Error, Result};
use axum::extract::{Path, RawQuery, Request, State};
use axum::http::{header, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use std::convert::Infallible;
use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;

/// How often the repositories are read while a page listens.
const POLL: Duration = Duration::from_secs(5);

/// The committed build of `web/`: the binary needs no file beside it, and building it needs no Node.
const PAGE: [(&str, &str, &str); 3] = [
    (
        "/",
        "text/html; charset=utf-8",
        include_str!("../../web/dist/index.html"),
    ),
    (
        "/app.js",
        "text/javascript; charset=utf-8",
        include_str!("../../web/dist/app.js"),
    ),
    (
        "/app.css",
        "text/css; charset=utf-8",
        include_str!("../../web/dist/app.css"),
    ),
];

const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; \
                   img-src 'self' data:; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

struct App {
    roots: Vec<PathBuf>,
    changed: watch::Sender<u64>,
    numbers: Numbers,
    records: Records,
    /// One annotation at a time: each one may hold hundreds of megabytes.
    annotating: Arc<tokio::sync::Mutex<()>>,
}

pub(super) fn serve(port: u16, roots: Vec<PathBuf>) -> Result<u8> {
    let io = |e: std::io::Error| Error::repository(format!("serve on 127.0.0.1:{port}: {e}"));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(io)?;
    runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, port))
            .await
            .map_err(io)?;
        let port = listener.local_addr().map_err(io)?.port();
        let changed = watch::Sender::new(0);
        let app = Arc::new(App {
            roots,
            numbers: Numbers::new(changed.clone()),
            records: Records::default(),
            annotating: Default::default(),
            changed,
        });
        tokio::spawn(poll(app.clone()));
        let page = PAGE
            .into_iter()
            .fold(Router::new(), |router, (path, kind, body)| {
                let answer = move || async move { ([(header::CONTENT_TYPE, kind)], body) };
                router.route(path, get(answer))
            });
        let router = page
            .route("/api/v1/overview", get(overview))
            .route("/api/v1/ends", get(ends))
            .route("/api/v1/work-items/{repo}", get(item_list))
            .route("/api/v1/work-items/{repo}/{number}", get(item_page))
            .route("/api/v1/work-items/{repo}/tasks/{task}", get(task_items))
            .route("/api/v1/events", get(events))
            .route("/api/v1/tasks/{repo}/{task}", get(task))
            .route("/api/v1/tasks/{repo}/{task}/numbers", get(numbers))
            .route("/api/v1/tasks/{repo}/{task}/diff/{file}", get(net_diff))
            .route("/api/v1/tasks/{repo}/{task}/records/{record}", get(commit))
            .route(
                "/api/v1/tasks/{repo}/{task}/records/{record}/diff/{file}",
                get(commit_diff),
            )
            .route("/api/v1/files/{repo}", get(file_tree))
            .route("/api/v1/files/{repo}/content", get(file_content))
            .route("/api/v1/files/{repo}/annotate", get(file_annotation))
            .route("/api/v1/files/{repo}/history", get(file_history))
            .route("/api/v1/records/{repo}", get(record_log))
            .route("/api/v1/records/{repo}/{record}", get(record_page))
            .route(
                "/api/v1/records/{repo}/{record}/numbers",
                get(record_numbers),
            )
            .route(
                "/api/v1/records/{repo}/{record}/diff/{file}",
                get(record_diff),
            )
            .layer(middleware::from_fn(move |request: Request, next: Next| {
                guard(port, request, next)
            }))
            .with_state(app);
        println!("http://127.0.0.1:{port}/");
        axum::serve(listener, router).await.map_err(io)?;
        Ok(0)
    })
}

/// Another site must not read the answers: not by a name that resolves here (Host), nor from its own page (Origin).
async fn guard(port: u16, request: Request, next: Next) -> Response {
    let mut response = match refusal(port, &request) {
        Some(status) => status.into_response(),
        None => next.run(request).await,
    };
    let headers = response.headers_mut();
    for (name, value) in [
        (header::CONTENT_SECURITY_POLICY, CSP),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::CACHE_CONTROL, "no-store"),
        (header::REFERRER_POLICY, "no-referrer"),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    response
}

fn refusal(port: u16, request: &Request) -> Option<StatusCode> {
    let ours = [format!("127.0.0.1:{port}"), format!("localhost:{port}")];
    // `Err` for a repeated or unreadable header: it is not ours.
    let one = |name: header::HeaderName| {
        let mut values = request.headers().get_all(name).iter();
        let first = values.next().map(|value| value.to_str().unwrap_or(""));
        match values.next() {
            Some(_) => Err(()),
            None => Ok(first),
        }
    };
    let our_host = one(header::HOST)
        .is_ok_and(|host| host.is_some_and(|host| ours.iter().any(|name| name == host)));
    let our_origin = one(header::ORIGIN).is_ok_and(|origin| {
        origin.is_none_or(|origin| ours.iter().any(|h| origin == format!("http://{h}")))
    });
    if !our_host || !our_origin {
        Some(StatusCode::FORBIDDEN)
    } else if request.method() != Method::GET {
        Some(StatusCode::METHOD_NOT_ALLOWED)
    } else {
        None
    }
}

async fn read(app: &Arc<App>) -> Option<String> {
    let app = app.clone();
    let read = move || shown::json(&snapshot::overview(&app.roots, &app.numbers));
    tokio::task::spawn_blocking(read).await.ok()?.ok()
}

async fn overview(State(app): State<Arc<App>>) -> Response {
    match read(&app).await {
        Some(body) => ([(header::CONTENT_TYPE, "application/json")], body).into_response(),
        None => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

async fn ends(State(app): State<Arc<App>>) -> Response {
    answer(app, |app| Some(snapshot::ends(&app.roots))).await
}

/// Reads off the loop; what is not there is not found.
async fn answer<T, F>(app: Arc<App>, read: F) -> Response
where
    T: serde::Serialize + Send + 'static,
    F: FnOnce(&App) -> Option<T> + Send + 'static,
{
    let body = tokio::task::spawn_blocking(move || read(&app).map(|found| shown::json(&found)));
    match body.await {
        Ok(Some(Ok(body))) => ([(header::CONTENT_TYPE, "application/json")], body).into_response(),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        _ => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

async fn item_list(State(app): State<Arc<App>>, Path(repo): Path<String>) -> Response {
    answer(app, move |app| work_items::list(&app.roots, &repo)).await
}
async fn item_page(
    State(app): State<Arc<App>>,
    Path((repo, number)): Path<(String, u32)>,
) -> Response {
    answer(app, move |app| {
        work_items::page(&app.roots, &app.numbers, &repo, number)
    })
    .await
}
async fn task_items(
    State(app): State<Arc<App>>,
    Path((repo, task)): Path<(String, String)>,
) -> Response {
    answer(app, move |app| {
        work_items::task_items(&app.roots, &repo, &task)
    })
    .await
}

async fn record_log(
    State(app): State<Arc<App>>,
    Path(repo): Path<String>,
    RawQuery(query): RawQuery,
) -> Response {
    let wanted = records::Wanted::parse(query.as_deref().unwrap_or_default());
    answer(app, move |app| {
        app.records.log(&app.roots, &app.numbers, &repo, &wanted)
    })
    .await
}

async fn file_tree(
    State(app): State<Arc<App>>,
    Path(repo): Path<String>,
    RawQuery(query): RawQuery,
) -> Response {
    let wanted = files::Wanted::parse(query.as_deref().unwrap_or_default());
    answer(app, move |app| {
        let stand = app
            .records
            .stand(&app.roots, &app.numbers, &repo, wanted.at.as_deref())?;
        files::tree(&repo, stand)
    })
    .await
}

async fn file_content(
    State(app): State<Arc<App>>,
    Path(repo): Path<String>,
    RawQuery(query): RawQuery,
) -> Response {
    let wanted = files::Wanted::parse(query.as_deref().unwrap_or_default());
    answer(app, move |app| {
        let stand = app
            .records
            .stand(&app.roots, &app.numbers, &repo, wanted.at.as_deref())?;
        files::content(&repo, stand, wanted.path.as_deref()?)
    })
    .await
}

async fn file_annotation(
    State(app): State<Arc<App>>,
    Path(repo): Path<String>,
    RawQuery(query): RawQuery,
) -> Response {
    let wanted = files::Wanted::parse(query.as_deref().unwrap_or_default());
    // The turn goes with the work: it is free again when the work ends, not when the page stops waiting.
    let turn = app.annotating.clone().lock_owned().await;
    answer(app, move |app| {
        let _turn = turn;
        let stand = app
            .records
            .stand(&app.roots, &app.numbers, &repo, wanted.at.as_deref())?;
        history::annotate(&repo, stand, wanted.path.as_deref()?)
    })
    .await
}

async fn file_history(
    State(app): State<Arc<App>>,
    Path(repo): Path<String>,
    RawQuery(query): RawQuery,
) -> Response {
    let wanted = files::Wanted::parse(query.as_deref().unwrap_or_default());
    answer(app, move |app| {
        let stand = app
            .records
            .stand(&app.roots, &app.numbers, &repo, wanted.at.as_deref())?;
        history::history(&repo, stand, wanted.path.as_deref()?)
    })
    .await
}

async fn record_page(
    State(app): State<Arc<App>>,
    Path((repo, record)): Path<(String, String)>,
) -> Response {
    answer(app, move |app| {
        app.records.page(&app.roots, &app.numbers, &repo, &record)
    })
    .await
}

async fn record_numbers(
    State(app): State<Arc<App>>,
    Path((repo, record)): Path<(String, String)>,
) -> Response {
    answer(app, move |app| {
        app.records.numbers(&app.roots, &repo, &record)
    })
    .await
}

async fn record_diff(
    State(app): State<Arc<App>>,
    Path((repo, record, file)): Path<(String, String, usize)>,
) -> Response {
    answer(app, move |app| {
        app.records
            .diff(&app.roots, &app.numbers, &repo, &record, file)
    })
    .await
}

async fn task(State(app): State<Arc<App>>, Path((repo, task)): Path<(String, String)>) -> Response {
    answer(app, move |app| {
        task_page::task(&app.roots, &app.numbers, &repo, &task)
    })
    .await
}

async fn numbers(
    State(app): State<Arc<App>>,
    Path((repo, task)): Path<(String, String)>,
) -> Response {
    answer(app, move |app| {
        task_page::ended_numbers(&app.roots, &app.numbers, &repo, &task)
    })
    .await
}

async fn net_diff(
    State(app): State<Arc<App>>,
    Path((repo, task, file)): Path<(String, String, usize)>,
) -> Response {
    answer(app, move |app| {
        task_page::net_diff(&app.roots, &repo, &task, file)
    })
    .await
}

async fn commit(
    State(app): State<Arc<App>>,
    Path((repo, task, commit)): Path<(String, String, String)>,
) -> Response {
    answer(app, move |app| {
        task_page::commit_page(&app.roots, &repo, &task, &commit)
    })
    .await
}

async fn commit_diff(
    State(app): State<Arc<App>>,
    Path((repo, task, commit, file)): Path<(String, String, String, usize)>,
) -> Response {
    answer(app, move |app| {
        task_page::commit_diff(&app.roots, &repo, &task, &commit, file)
    })
    .await
}

/// Tells the pages that something changed, never what: they ask again.
async fn poll(app: Arc<App>) {
    let mut last = None;
    loop {
        if app.changed.receiver_count() > 0 {
            let roots = app.clone();
            let tips = tokio::task::spawn_blocking(move || {
                (records::tips(&roots.roots), work_items::tips(&roots.roots))
            })
            .await;
            let now = Some((read(&app).await, tips.ok()));
            if now != last {
                last = now;
                app.changed.send_modify(|n| *n += 1);
            }
        } else {
            last = None;
        }
        tokio::time::sleep(POLL).await;
    }
}

async fn events(
    State(app): State<Arc<App>>,
) -> Sse<impl futures_util::Stream<Item = std::result::Result<Event, Infallible>>> {
    // The first event makes a page that reconnects ask again.
    let start = (app.changed.subscribe(), true);
    let stream = futures_util::stream::unfold(start, |(mut changed, first)| async move {
        if !first {
            changed.changed().await.ok()?;
        }
        // A browser drops an event without data.
        let event = Event::default().event("changed").data("{}");
        Some((Ok(event), (changed, false)))
    });
    Sse::new(stream).keep_alive(KeepAlive::default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_annotation_waits_until_the_one_before_it_has_ended() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        runtime.block_on(async {
            let changed = watch::Sender::new(0);
            let app = Arc::new(App {
                roots: Vec::new(),
                numbers: Numbers::new(changed.clone()),
                records: Records::default(),
                annotating: Default::default(),
                changed,
            });
            let turn = app.annotating.clone().lock_owned().await;
            let mut next = std::pin::pin!(file_annotation(
                State(app.clone()),
                Path("x".to_owned()),
                RawQuery(None),
            ));
            let wait = std::time::Duration::from_millis(200);
            assert!(tokio::time::timeout(wait, &mut next).await.is_err());
            drop(turn);
            assert_eq!(next.await.status(), StatusCode::NOT_FOUND);
        });
    }
}
