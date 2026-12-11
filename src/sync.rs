//! `kz sync`: prefetch what the TUI shows into the cache.
//!
//! The cache key is the exact URL and body, so sync sends the same `Request`s the
//! views send and runs them through the same `execute`.
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use anyhow::{Context as _, Result, bail};

use crate::api::{Client, Scope};
use crate::app::{Request, Response};
use crate::views::{board, pull_requests, work_items};

const WORKERS: usize = 4;

pub fn run(
    client: &Client,
    orgs: &[String],
    project: Option<String>,
    team: Option<String>,
) -> Result<()> {
    let org = orgs
        .first()
        .context("no organization: set AZURE_DEVOPS_ORGS")?;
    let Some(project) = project else {
        bail!("kz sync needs ADO_PROJECT, the project to prefetch");
    };
    let scope = Scope {
        org: org.clone(),
        project,
    };
    let started = Instant::now();
    println!("syncing {} / {}", scope.org, scope.project);

    let mut done: Vec<(&'static str, usize)> = Vec::new();
    let mut failed = 0;
    let teams = match team {
        Some(team) => vec![team],
        None => match client.my_teams(&scope) {
            Ok(teams) => {
                done.push(("team list", 1));
                teams.into_iter().map(|team| team.name).collect()
            }
            Err(error) => {
                failed += 1;
                eprintln!("failed: team list: {error:#}");
                Vec::new()
            }
        },
    };
    let mut wave = initial_requests(&scope, &teams);
    while !wave.is_empty() {
        let mut next = Vec::new();
        for (request, response) in execute_all(client, wave) {
            let kind = kind(&request);
            match failure(&response) {
                // Teams like a release train have no sprints. Nothing to cache there.
                Some(error) if error.contains("has no iterations") => {
                    count(&mut done, "teams without iterations")
                }
                Some(error) => {
                    failed += 1;
                    eprintln!("failed: {kind}: {error}");
                }
                None => count(&mut done, kind),
            }
            next.extend(follow_ups(&scope, &response));
        }
        wave = next;
    }

    let total: usize = done.iter().map(|(_, count)| count).sum::<usize>() + failed;
    for (kind, count) in &done {
        println!("  {count:>4}  {kind}");
    }
    println!(
        "{total} requests in {:.1}s, {failed} failed",
        started.elapsed().as_secs_f64()
    );
    if failed > 0 {
        bail!("{failed} of {total} requests failed");
    }
    Ok(())
}

fn count(done: &mut Vec<(&'static str, usize)>, kind: &'static str) {
    match done.iter_mut().find(|(name, _)| *name == kind) {
        Some((_, count)) => *count += 1,
        None => done.push((kind, 1)),
    }
}

/// Requests that need nothing but the scope and team names.
fn initial_requests(scope: &Scope, teams: &[String]) -> Vec<Request> {
    let mut requests = vec![
        Request::Me {
            org: scope.org.clone(),
        },
        Request::Projects {
            org: scope.org.clone(),
        },
    ];
    requests.extend(work_items::PRESETS.iter().map(|(_, clause)| {
        Request::WorkItems(work_items::Request::Query {
            scope: scope.clone(),
            wiql: crate::api::work_items::wiql(clause),
        })
    }));
    requests.extend(teams.iter().map(|team| {
        Request::Board(board::Request::Iterations {
            scope: scope.clone(),
            team: Some(team.clone()),
        })
    }));
    requests
}

/// What the TUI fetches next after seeing `response`.
fn follow_ups(scope: &Scope, response: &Response) -> Vec<Request> {
    match response {
        Response::Me(Ok(me)) => vec![Request::PullRequests(pull_requests::Request::List {
            scope: scope.clone(),
            me: me.id.clone(),
        })],
        Response::WorkItems(work_items::Response::Query {
            wiql,
            result: Ok(items),
        }) if *wiql == crate::api::work_items::wiql(work_items::PRESETS[0].1) => items
            .iter()
            .map(|item| {
                Request::WorkItems(work_items::Request::Detail {
                    scope: scope.clone(),
                    id: item.id,
                })
            })
            .collect(),
        Response::Board(board::Response::Iterations(Ok((team, iterations)))) => {
            vec![Request::Board(board::Request::Items {
                scope: scope.clone(),
                team: team.clone(),
                iteration_id: iterations
                    [board::pick_iteration(iterations, &crate::api::board::today())]
                .id
                .clone(),
            })]
        }
        Response::PullRequests(pull_requests::Response::List(Ok(rows))) => rows
            .iter()
            .map(|(_, pull_request)| {
                Request::PullRequests(pull_requests::Request::Detail {
                    scope: scope.clone(),
                    repository: pull_request.repository.id.clone(),
                    id: pull_request.pull_request_id,
                })
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn kind(request: &Request) -> &'static str {
    match request {
        Request::Me { .. } => "identity",
        Request::Projects { .. } => "project list",
        Request::WorkItems(work_items::Request::Query { .. }) => "work item queries",
        Request::WorkItems(_) => "work item details",
        Request::Board(board::Request::Iterations { .. }) => "team iterations",
        Request::Board(_) => "sprint boards",
        Request::PullRequests(pull_requests::Request::List { .. }) => "pull request lists",
        Request::PullRequests(_) => "pull request details",
    }
}

fn failure(response: &Response) -> Option<String> {
    let error = match response {
        Response::Me(Err(error))
        | Response::Projects(Err(error))
        | Response::WorkItems(work_items::Response::Query {
            result: Err(error), ..
        })
        | Response::WorkItems(work_items::Response::Detail {
            result: Err(error), ..
        })
        | Response::Board(board::Response::Iterations(Err(error)))
        | Response::Board(board::Response::Items {
            result: Err(error), ..
        })
        | Response::PullRequests(pull_requests::Response::List(Err(error)))
        | Response::PullRequests(pull_requests::Response::Detail(_, Err(error))) => error,
        _ => return None,
    };
    Some(format!("{error:#}"))
}

/// Runs `requests` on up to `WORKERS` threads. Results keep the request order.
fn execute_all(client: &Client, requests: Vec<Request>) -> Vec<(Request, Response)> {
    let next = AtomicUsize::new(0);
    let results = Mutex::new(Vec::with_capacity(requests.len()));
    std::thread::scope(|threads| {
        for _ in 0..WORKERS.min(requests.len()) {
            threads.spawn(|| {
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(request) = requests.get(index) else {
                        break;
                    };
                    let response = crate::execute(client, request.clone());
                    results
                        .lock()
                        .unwrap()
                        .push((index, request.clone(), response));
                }
            });
        }
    });
    let mut results = results.into_inner().unwrap();
    results.sort_by_key(|(index, _, _)| *index);
    results
        .into_iter()
        .map(|(_, request, response)| (request, response))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::ListResponse;
    use crate::api::Me;
    use crate::api::pull_requests::PullRequest;
    use crate::api::work_items::WorkItem;

    fn scope() -> Scope {
        Scope {
            org: "acme".into(),
            project: "P".into(),
        }
    }

    #[test]
    fn initial_requests_match_what_the_views_send() {
        let requests = initial_requests(&scope(), &["INFRA".into()]);
        assert_eq!(requests[0], Request::Me { org: "acme".into() });
        // Same query the work items view sends on activation.
        let mut view = work_items::State::default();
        let context = crate::app::Context {
            org: "acme".into(),
            project: Some("P".into()),
            ..Default::default()
        };
        let [crate::app::Effect::Fetch(first_query)] = &view.on_activate(&context)[..] else {
            panic!("expected one fetch");
        };
        assert!(requests.contains(first_query));
        let queries = requests
            .iter()
            .filter(|request| matches!(request, Request::WorkItems(_)))
            .count();
        assert_eq!(queries, work_items::PRESETS.len());
        assert!(
            requests.contains(&Request::Board(board::Request::Iterations {
                scope: scope(),
                team: Some("INFRA".into()),
            }))
        );
    }

    #[test]
    fn follow_ups_fetch_details_of_my_items_boards_and_pull_requests() {
        let me = Response::Me(Ok(Me {
            id: "me-1".into(),
            name: "Jane".into(),
        }));
        assert_eq!(
            follow_ups(&scope(), &me),
            [Request::PullRequests(pull_requests::Request::List {
                scope: scope(),
                me: "me-1".into(),
            })]
        );

        let items: Vec<WorkItem> =
            serde_json::from_str(r#"[{"id":5,"rev":1,"fields":{}},{"id":6,"rev":1,"fields":{}}]"#)
                .unwrap();
        let assigned = |preset: usize| {
            Response::WorkItems(work_items::Response::Query {
                wiql: crate::api::work_items::wiql(work_items::PRESETS[preset].1),
                result: Ok(items.clone()),
            })
        };
        assert_eq!(
            follow_ups(&scope(), &assigned(0)),
            [5, 6].map(|id| Request::WorkItems(work_items::Request::Detail { scope: scope(), id }))
        );
        assert!(follow_ups(&scope(), &assigned(1)).is_empty());

        let iterations = crate::api::board::tests::iterations();
        let board = Response::Board(board::Response::Iterations(Ok((
            "INFRA".into(),
            iterations,
        ))));
        assert_eq!(
            follow_ups(&scope(), &board),
            [Request::Board(board::Request::Items {
                scope: scope(),
                team: "INFRA".into(),
                iteration_id: "b".into(),
            })]
        );

        let list: ListResponse<PullRequest> =
            serde_json::from_str(crate::api::pull_requests::tests::LIST).unwrap();
        let rows = list
            .value
            .into_iter()
            .map(|pull_request| (pull_requests::Section::ToReview, pull_request))
            .collect();
        let pull_requests = Response::PullRequests(pull_requests::Response::List(Ok(rows)));
        assert_eq!(
            follow_ups(&scope(), &pull_requests),
            [Request::PullRequests(pull_requests::Request::Detail {
                scope: scope(),
                repository: "repo-1".into(),
                id: 21527,
            })]
        );
    }

    #[test]
    fn failures_are_reported_and_successes_are_not() {
        assert_eq!(
            failure(&Response::Me(Err(anyhow::anyhow!("401")))).as_deref(),
            Some("401")
        );
        assert!(failure(&Response::Projects(Ok(Vec::new()))).is_none());
    }
}
