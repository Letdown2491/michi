//! Answers the control socket's requests; see `crate::control`. For testing
//! only, built with the `control` feature.

use gpui::{Context, Window};

use super::Browser;
use crate::control::Request;

impl Browser {
    pub(super) fn answer_control(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(control) = self.control.clone() else { return };
        for request in control.take() {
            let command = request.command.clone();
            match command.as_str() {
                "page" => self.control_page(request),
                "tabs" => {
                    let lines: Vec<String> = self
                        .tabs
                        .iter()
                        .map(|tab| {
                            let active = if tab.id == self.active { "*" } else { " " };
                            format!("{active} {} {} {}", tab.id, tab.uri, tab.title)
                        })
                        .collect();
                    request.answer(if lines.is_empty() { "no tabs".to_string() } else { lines.join("\n") });
                }
                "go" => {
                    let Some(address) = crate::tabs::typed_address(&request.argument) else {
                        request.answer("error: not an address");
                        continue;
                    };
                    match self.active_page() {
                        Some(page) => page.load_uri(&address),
                        None => match self.open_tab(Some(&address), None, cx) {
                            Ok(id) => self.activate(id, window, cx),
                            Err(error) => {
                                request.answer(format!("error: {error:#}"));
                                continue;
                            }
                        },
                    }
                    request.answer("ok");
                }
                "eval" => match self.active_page() {
                    Some(page) => {
                        let script = request.argument.clone();
                        let reply = request.answer_later();
                        page.evaluate(&script, None, false, move |result| {
                            let text = match result {
                                Ok(value) => value,
                                Err(error) => format!("error: {error:#}"),
                            };
                            reply.send(text).ok();
                        });
                    }
                    None => request.answer("error: no tab"),
                },
                other => request.answer(format!("error: unknown request {other:?}; try page, tabs, go or eval")),
            }
        }
    }

    /// The current tab's state, then the page's problems, once the page
    /// has said what they are.
    fn control_page(&self, request: Request) {
        let Some(tab) = self.tab(self.active) else {
            request.answer("no tab");
            return;
        };
        let state = if tab.loading { format!("loading {:.0}%", tab.progress * 100.) } else { "loaded".to_string() };
        let summary =
            format!("address: {}\ntitle: {}\nstate: {state}\nblocked: {}", tab.uri, tab.title, tab.blocked.total());
        let Some(page) = tab.page.clone() else {
            request.answer(format!("{summary}\nproblems: the page isn't loaded"));
            return;
        };
        let reply = request.answer_later();
        page.evaluate(michi_engine::PROBLEMS_SCRIPT, None, false, move |result| {
            let problems = match result.map(|json| serde_json::from_str::<Vec<String>>(&json)) {
                Ok(Ok(list)) if list.is_empty() => "problems: none".to_string(),
                Ok(Ok(list)) => format!("problems:\n{}", counted(&list).join("\n")),
                Ok(Err(error)) => format!("problems: couldn't read them: {error}"),
                Err(error) => format!("problems: couldn't ask the page: {error:#}"),
            };
            reply.send(format!("{summary}\n{problems}")).ok();
        });
    }
}

/// The problems in order, each once, with how many times it happened.
fn counted(problems: &[String]) -> Vec<String> {
    let mut seen: Vec<(&str, usize)> = Vec::new();
    for problem in problems {
        match seen.iter_mut().find(|(p, _)| *p == problem.as_str()) {
            Some((_, count)) => *count += 1,
            None => seen.push((problem, 1)),
        }
    }
    seen.into_iter()
        .map(|(problem, count)| if count > 1 { format!("  {problem} ({count} times)") } else { format!("  {problem}") })
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn counts_repeated_problems() {
        let list = ["a".to_string(), "b".to_string(), "a".to_string()];
        assert_eq!(super::counted(&list), ["  a (2 times)", "  b"]);
    }
}
