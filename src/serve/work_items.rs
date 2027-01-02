//! The current backlog of one fixed place. Repositories are explicit; no request supplies a disk path.
use super::{numbers::Numbers, snapshot};
use crate::task_storage::store::{links, read, work_items};
use std::path::PathBuf;
use stw_model::web::{
    WebItemTask, WebTaskItem, WebTaskItems, WebWorkItem, WebWorkItemPage, WebWorkItems,
};

fn row(number: u32, item: crate::error::Result<work_items::Item>) -> WebWorkItem {
    match item {
        Ok(item) => WebWorkItem {
            number,
            id: Some(item.fields.id),
            title: Some(item.fields.title),
            state: Some(item.fields.state.as_str().into()),
            priority: Some(item.fields.priority.as_str().into()),
            description: Some(item.description),
            problem: None,
        },
        Err(_) => WebWorkItem {
            number,
            id: None,
            title: None,
            state: None,
            priority: None,
            description: None,
            problem: Some("This work item cannot be read.".into()),
        },
    }
}

pub(super) fn list(roots: &[PathBuf], key: &str) -> Option<WebWorkItems> {
    let (root, _) = snapshot::served(roots, key)?;
    Some(match work_items::in_repository(&root) {
        Ok((source, _, items)) => WebWorkItems {
            api: "v1".into(), source: Some(source),
            items: Some(items.into_iter().map(|(number, item)| row(number, item)).collect()), problem: None,
        },
        Err(_) => WebWorkItems { api: "v1".into(), source: None, items: None,
            problem: Some("The work item source cannot be read. Check its registration and fixed place with stw wi source.".into()) },
    })
}

pub(super) fn page(
    roots: &[PathBuf],
    numbers: &Numbers,
    key: &str,
    number: u32,
) -> Option<WebWorkItemPage> {
    let (root, _) = snapshot::served(roots, key)?;
    let (source, item) = work_items::one_in_repository(&root, number).ok()??;
    let source = Some(source);
    let item = row(number, item);
    let mut tasks = Vec::new();
    let mut tasks_problem = None;
    if let (Some(source), Some(item_id)) = (&source, &item.id) {
        for root in roots {
            let known = match read::tasks(root)
                .and_then(|view| {
                    view.ok_or_else(|| crate::error::Error::preflight("not registered"))
                })
                .and_then(|view| read::item_links(&view))
            {
                Ok(links) => links,
                Err(_) => {
                    tasks_problem = Some("Some served Task links cannot be read.".into());
                    continue;
                }
            };
            let Some(ids) = known.get(&(source.clone(), item_id.clone())) else {
                continue;
            };
            let view = snapshot::repository(
                root,
                snapshot::served(roots, &snapshot::stand_in(root))?.1,
                numbers,
            );
            for task in view.tasks.into_iter().filter(|task| ids.contains(&task.id)) {
                tasks.push(WebItemTask {
                    repository: view.key.clone(),
                    repository_name: view.name.clone(),
                    task: task.id,
                    short: task.short,
                    title: task.title,
                    state: task.state,
                });
            }
        }
    }
    if item.id.is_none() {
        tasks_problem = Some("Task links are unknown because this item cannot be read.".into());
    }
    Some(WebWorkItemPage {
        api: "v1".into(),
        source,
        item,
        tasks,
        tasks_problem,
    })
}

pub(super) fn task_items(roots: &[PathBuf], key: &str, task: &str) -> Option<WebTaskItems> {
    let (root, _) = snapshot::served(roots, key)?;
    let items = links::in_repository(&root, task)
        .ok()?
        .into_iter()
        .map(|link| WebTaskItem {
            id: link.id,
            number: link
                .work_item
                .and_then(|number| crate::work_item::domain::number(&number).ok()),
            title: link.title,
            changed: link.changed,
        })
        .collect();
    Some(WebTaskItems {
        api: "v1".into(),
        items,
    })
}

/// The private state of an external place participates in the existing event stream, without reading its text.
pub(super) fn tips(roots: &[PathBuf]) -> Vec<Option<(String, gix::ObjectId)>> {
    roots
        .iter()
        .map(|root| {
            work_items::location(root)
                .ok()
                .map(|place| (snapshot::stand_in(&place.directory), place.tip))
        })
        .collect()
}
