use std::ops::Range;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use fancy_regex::{Assertion, Expr, LookAround};

use super::CaseMode;

/// The dependency supplies syntax parsing and linear character classes. Native
/// captures and backreferences operate on UTF-16 units, including case pairs
/// whose UTF-8 encodings have different lengths, so they are evaluated here.
pub(super) struct Engine {
    fast: Option<fancy_regex::Regex>,
    backend_slots: Vec<GroupAction>,
    nodes: Vec<Node>,
    root: usize,
    slots: usize,
    whole_match_slot: usize,
    ecmascript: bool,
    case: CaseMode,
}

#[derive(Clone, Copy, Default)]
pub(super) struct GroupAction {
    pub capture: Option<usize>,
    pub balance: Option<usize>,
}

struct Capture {
    range: Range<usize>,
    previous: Option<usize>,
}

enum Node {
    Empty,
    Any(bool),
    Literal(Vec<char>, bool),
    Class(fancy_regex::Regex),
    Assertion(Assertion),
    Concat(Vec<usize>),
    Alt(Vec<usize>),
    Group(GroupAction, usize),
    Look(usize, LookAround),
    Repeat {
        child: usize,
        min: usize,
        max: usize,
        greedy: bool,
    },
    Backref(usize, bool),
    Exists(usize),
    Conditional {
        condition: usize,
        yes: usize,
        no: usize,
    },
    Atomic(usize),
    PreviousEnd,
}

#[derive(Clone)]
enum Task {
    Node(usize),
    CloseGroup {
        action: GroupAction,
        start: usize,
    },
    Repeat {
        child: usize,
        min: usize,
        max: usize,
        greedy: bool,
        count: usize,
        previous: Option<usize>,
    },
}

#[derive(Clone)]
struct State {
    position: usize,
    groups: Vec<Option<usize>>,
    tasks: Vec<Task>,
}

struct Budget {
    deadline: Instant,
    remaining: usize,
    depth: usize,
    search_start: usize,
    captures: Vec<Capture>,
}

impl Budget {
    fn step(&mut self) -> Result<()> {
        ensure!(self.remaining > 0, "matcher backtracking limit exceeded");
        self.remaining -= 1;
        if self.remaining.is_multiple_of(128) {
            ensure!(
                Instant::now() < self.deadline,
                "matcher regular expression timed out"
            );
        }
        Ok(())
    }
}

impl Engine {
    pub fn new(
        pattern: &str,
        backend_slots: &[GroupAction],
        slots: usize,
        ecmascript: bool,
        case: CaseMode,
    ) -> Result<Self> {
        let tree = Expr::parse_tree(pattern).context("invalid matcher regular expression")?;
        let hard = |expr: &Expr| {
            matches!(
                expr,
                Expr::Backref { .. }
                    | Expr::BackrefExistsCondition { .. }
                    | Expr::Conditional { .. }
            ) || matches!(expr, Expr::Repeat { child, .. } if matches!(child.as_ref(), Expr::Repeat { .. }) || child.has_descendant(|expr| matches!(expr, Expr::Repeat { .. })))
                || matches!(expr, Expr::LookAround(child, LookAround::LookBehind | LookAround::LookBehindNeg)
                    if matches!(child.as_ref(), Expr::Group(_)) || child.has_descendant(|expr| matches!(expr, Expr::Group(_))))
        };
        let unique_slots: std::collections::HashSet<_> = backend_slots
            .iter()
            .filter_map(|action| action.capture)
            .collect();
        let fast = if !hard(&tree.expr)
            && !tree.expr.has_descendant(hard)
            && unique_slots.len() == backend_slots.len()
            && backend_slots.iter().all(|action| action.balance.is_none())
        {
            Some(fancy_regex::Regex::new(pattern)?)
        } else {
            None
        };
        let mut engine = Self {
            fast,
            backend_slots: backend_slots.to_vec(),
            ecmascript,
            case,
            nodes: Vec::new(),
            root: 0,
            slots,
            whole_match_slot: backend_slots[0]
                .capture
                .context("missing whole-match capture")?,
        };
        let mut next_group = 1;
        engine.root = engine.compile(&tree.expr, backend_slots, &mut next_group, 0)?;
        ensure!(
            next_group == backend_slots.len(),
            "matcher capture layout mismatch"
        );
        Ok(engine)
    }

    fn compile(
        &mut self,
        expr: &Expr,
        slots: &[GroupAction],
        next_group: &mut usize,
        depth: usize,
    ) -> Result<usize> {
        ensure!(
            depth < 256 && self.nodes.len() < 100_000,
            "matcher pattern is too complex"
        );
        let mut child = |expr: &Expr| self.compile(expr, slots, next_group, depth + 1);
        let node = match expr {
            Expr::Empty => Node::Empty,
            Expr::Any { newline, .. } => Node::Any(*newline),
            Expr::Literal { val, casei } => Node::Literal(val.chars().collect(), *casei),
            Expr::Delegate { inner, casei } => {
                ensure!(!casei, "matcher character class was not case translated");
                Node::Class(fancy_regex::Regex::new(&format!(r"\A(?:{inner})\z"))?)
            }
            Expr::Assertion(assertion) => Node::Assertion(*assertion),
            Expr::Concat(expressions) => {
                Node::Concat(expressions.iter().map(&mut child).collect::<Result<_>>()?)
            }
            Expr::Alt(expressions) => {
                Node::Alt(expressions.iter().map(&mut child).collect::<Result<_>>()?)
            }
            Expr::Group(expression) => {
                let action = *slots.get(*next_group).context("unknown matcher capture")?;
                *next_group += 1;
                let child = self.compile(expression, slots, next_group, depth + 1)?;
                Node::Group(action, child)
            }
            Expr::LookAround(expression, look) => Node::Look(child(expression)?, *look),
            Expr::Repeat {
                child: expression,
                lo,
                hi,
                greedy,
            } => Node::Repeat {
                child: child(expression)?,
                min: *lo,
                max: *hi,
                greedy: *greedy,
            },
            Expr::Backref { group, casei } => Node::Backref(
                slots
                    .get(*group)
                    .and_then(|action| action.capture)
                    .context("unknown matcher backreference")?,
                *casei,
            ),
            Expr::BackrefExistsCondition { group, .. } => Node::Exists(
                slots
                    .get(*group)
                    .and_then(|action| action.capture)
                    .context("unknown matcher conditional")?,
            ),
            Expr::Conditional {
                condition,
                true_branch,
                false_branch,
            } => Node::Conditional {
                condition: child(condition)?,
                yes: child(true_branch)?,
                no: child(false_branch)?,
            },
            Expr::AtomicGroup(expression) => Node::Atomic(child(expression)?),
            Expr::ContinueFromPreviousMatchEnd => Node::PreviousEnd,
            _ => bail!("unsupported matcher regular expression construct"),
        };
        let id = self.nodes.len();
        self.nodes.push(node);
        Ok(id)
    }

    pub fn captures(&self, line: &str, timeout: Duration) -> Result<Option<Vec<Option<String>>>> {
        let input: Vec<char> = line.chars().collect();
        self.capture_ranges(line, 0, timeout).map(|ranges| {
            ranges.map(|ranges| {
                ranges
                    .into_iter()
                    .map(|range| range.map(|range| input[range].iter().collect()))
                    .collect()
            })
        })
    }

    pub fn capture_ranges(
        &self,
        line: &str,
        start: usize,
        timeout: Duration,
    ) -> Result<Option<Vec<Option<Range<usize>>>>> {
        if let Some(regex) = &self.fast {
            let started = Instant::now();
            let byte_start = line
                .char_indices()
                .nth(start)
                .map(|(byte, _)| byte)
                .unwrap_or(line.len());
            let captures = regex.captures_from_pos(line, byte_start)?;
            ensure!(
                started.elapsed() < timeout,
                "matcher regular expression timed out"
            );
            return Ok(captures.map(|captures| {
                let mut groups = vec![None; self.slots];
                for (backend, action) in self.backend_slots.iter().enumerate() {
                    let Some(slot) = action.capture else {
                        continue;
                    };
                    groups[slot] = captures.get(backend).map(|capture| {
                        line[..capture.start()].chars().count()
                            ..line[..capture.end()].chars().count()
                    });
                }
                groups
            }));
        }
        let input: Vec<char> = line.chars().collect();
        let mut budget = Budget {
            deadline: Instant::now()
                .checked_add(timeout)
                .context("invalid matcher timeout")?,
            remaining: 100_000_000,
            depth: 0,
            search_start: start,
            captures: Vec::new(),
        };
        for position in start..=input.len() {
            budget.step()?;
            let state = State {
                position,
                groups: vec![None; self.slots],
                tasks: vec![Task::Node(self.root)],
            };
            if let Some(mut state) = self.run(&input, state, false, &mut budget)? {
                let end = state.position;
                store_capture(
                    &mut state,
                    self.whole_match_slot,
                    position..end,
                    &mut budget,
                )?;
                return Ok(Some(
                    state
                        .groups
                        .iter()
                        .map(|capture| {
                            capture.map(|capture| budget.captures[capture].range.clone())
                        })
                        .collect(),
                ));
            }
        }
        Ok(None)
    }

    fn nested(
        &self,
        input: &[char],
        state: &State,
        node: usize,
        backwards: bool,
        budget: &mut Budget,
    ) -> Result<Option<State>> {
        ensure!(
            budget.depth < 128,
            "matcher assertion nesting limit exceeded"
        );
        budget.depth += 1;
        let nested = State {
            position: state.position,
            groups: state.groups.clone(),
            tasks: vec![Task::Node(node)],
        };
        let result = self.run(input, nested, backwards, budget);
        budget.depth -= 1;
        result
    }

    fn run(
        &self,
        input: &[char],
        initial: State,
        backwards: bool,
        budget: &mut Budget,
    ) -> Result<Option<State>> {
        let mut alternatives = vec![initial];
        while let Some(mut state) = alternatives.pop() {
            'branch: loop {
                budget.step()?;
                ensure!(
                    alternatives.len() < 65_536 && state.tasks.len() < 65_536,
                    "matcher backtracking stack limit exceeded"
                );
                let Some(task) = state.tasks.pop() else {
                    return Ok(Some(state));
                };
                let id = match task {
                    Task::Node(id) => id,
                    Task::CloseGroup { action, start } => {
                        let mut range = start.min(state.position)..start.max(state.position);
                        if let Some(slot) = action.balance {
                            let Some(head) = state.groups[slot] else {
                                break 'branch;
                            };
                            let capture = &budget.captures[head];
                            state.groups[slot] = capture.previous;
                            if range.start >= capture.range.end {
                                range.end = range.start;
                                range.start = capture.range.end;
                            } else if range.end <= capture.range.start {
                                range.start = range.end;
                                range.end = capture.range.start;
                            } else {
                                range.start = range.start.max(capture.range.start);
                                range.end = range.end.min(capture.range.end);
                            }
                        }
                        if let Some(slot) = action.capture {
                            store_capture(&mut state, slot, range, budget)?;
                        }
                        continue;
                    }
                    Task::Repeat {
                        child,
                        min,
                        max,
                        greedy,
                        count,
                        previous,
                    } => {
                        let can_stop = count >= min;
                        let can_repeat =
                            count < max && (previous != Some(state.position) || !can_stop);
                        if !can_repeat {
                            if can_stop {
                                continue;
                            }
                            break 'branch;
                        }
                        let mut repeated = state.clone();
                        repeated.tasks.push(Task::Repeat {
                            child,
                            min,
                            max,
                            greedy,
                            count: count + 1,
                            previous: Some(state.position),
                        });
                        repeated.tasks.push(Task::Node(child));
                        if !can_stop {
                            state = repeated;
                        } else if greedy {
                            alternatives.push(state);
                            state = repeated;
                        } else {
                            alternatives.push(repeated);
                        }
                        continue;
                    }
                };
                match &self.nodes[id] {
                    Node::Empty => {}
                    Node::Any(newline) => {
                        let Some((character, next)) = next_unit(input, state.position, backwards)
                        else {
                            break 'branch;
                        };
                        if !newline && character == '\n' {
                            break 'branch;
                        }
                        state.position = next;
                    }
                    Node::Literal(value, ignore_case) => {
                        let Some(next) = consume(
                            input,
                            state.position,
                            value,
                            backwards,
                            *ignore_case,
                            self.case,
                        ) else {
                            break 'branch;
                        };
                        state.position = next;
                    }
                    Node::Class(regex) => {
                        let Some((character, next)) = next_unit(input, state.position, backwards)
                        else {
                            break 'branch;
                        };
                        if !regex.is_match(character.encode_utf8(&mut [0; 4]))? {
                            break 'branch;
                        }
                        state.position = next;
                    }
                    Node::Assertion(assertion) => {
                        if !assertion_matches(assertion, input, state.position) {
                            break 'branch;
                        }
                    }
                    Node::Concat(children) => {
                        if backwards {
                            for child in children {
                                state.tasks.push(Task::Node(*child));
                            }
                        } else {
                            for child in children.iter().rev() {
                                state.tasks.push(Task::Node(*child));
                            }
                        }
                    }
                    Node::Alt(children) => {
                        let Some(first) = children.first() else {
                            break 'branch;
                        };
                        for child in children.iter().skip(1).rev() {
                            budget.step()?;
                            ensure!(
                                alternatives.len().saturating_mul(
                                    state.groups.len().saturating_add(state.tasks.len()).max(1)
                                ) < 1_000_000,
                                "matcher backtracking stack limit exceeded"
                            );
                            let mut branch = state.clone();
                            branch.tasks.push(Task::Node(*child));
                            alternatives.push(branch);
                        }
                        state.tasks.push(Task::Node(*first));
                    }
                    Node::Group(action, child) => {
                        state.tasks.push(Task::CloseGroup {
                            action: *action,
                            start: state.position,
                        });
                        state.tasks.push(Task::Node(*child));
                    }
                    Node::Look(child, look) => {
                        let negative =
                            matches!(look, LookAround::LookAheadNeg | LookAround::LookBehindNeg);
                        let backwards =
                            matches!(look, LookAround::LookBehind | LookAround::LookBehindNeg);
                        let matched = self.nested(input, &state, *child, backwards, budget)?;
                        if matched.is_some() == negative {
                            break 'branch;
                        }
                        if let Some(matched) = matched {
                            state.groups = matched.groups;
                        }
                    }
                    Node::Repeat {
                        child,
                        min,
                        max,
                        greedy,
                    } => state.tasks.push(Task::Repeat {
                        child: *child,
                        min: *min,
                        max: *max,
                        greedy: *greedy,
                        count: 0,
                        previous: None,
                    }),
                    Node::Backref(slot, ignore_case) => {
                        if let Some(head) = state.groups[*slot] {
                            let range = &budget.captures[head].range;
                            let Some(next) = consume(
                                input,
                                state.position,
                                &input[range.clone()],
                                backwards,
                                *ignore_case,
                                self.case,
                            ) else {
                                break 'branch;
                            };
                            state.position = next;
                        } else if !self.ecmascript {
                            break 'branch;
                        }
                    }
                    Node::Exists(slot) => {
                        if state.groups[*slot].is_none() {
                            break 'branch;
                        }
                    }
                    Node::Conditional { condition, yes, no } => {
                        let result = self.nested(input, &state, *condition, backwards, budget)?;
                        if let Some(result) = result {
                            state.groups = result.groups;
                            state.tasks.push(Task::Node(*yes));
                        } else {
                            state.tasks.push(Task::Node(*no));
                        }
                    }
                    Node::Atomic(child) => {
                        let Some(result) = self.nested(input, &state, *child, backwards, budget)?
                        else {
                            break 'branch;
                        };
                        state.groups = result.groups;
                        state.position = result.position;
                    }
                    Node::PreviousEnd => {
                        if state.position != budget.search_start {
                            break 'branch;
                        }
                    }
                }
            }
        }
        Ok(None)
    }
}

fn store_capture(
    state: &mut State,
    slot: usize,
    range: Range<usize>,
    budget: &mut Budget,
) -> Result<()> {
    ensure!(
        budget.captures.len() < 1_000_000,
        "matcher capture history limit exceeded"
    );
    let head = budget.captures.len();
    budget.captures.push(Capture {
        range,
        previous: state.groups[slot],
    });
    state.groups[slot] = Some(head);
    Ok(())
}

fn next_unit(input: &[char], position: usize, backwards: bool) -> Option<(char, usize)> {
    if backwards {
        let next = position.checked_sub(1)?;
        Some((*input.get(next)?, next))
    } else {
        Some((*input.get(position)?, position + 1))
    }
}

fn consume(
    input: &[char],
    position: usize,
    value: &[char],
    backwards: bool,
    ignore_case: bool,
    case: CaseMode,
) -> Option<usize> {
    let start = if backwards {
        position.checked_sub(value.len())?
    } else {
        position
    };
    let end = start.checked_add(value.len())?;
    let candidate = input.get(start..end)?;
    if !candidate
        .iter()
        .zip(value)
        .all(|(left, right)| *left == *right || (ignore_case && case_equal(*left, *right, case)))
    {
        return None;
    }
    Some(if backwards { start } else { end })
}

fn case_equal(left: char, right: char, case: CaseMode) -> bool {
    if u32::from(left) > 0xffff || u32::from(right) > 0xffff {
        return false;
    }
    case.groups()
        .any(|group| group.contains(&(left as u16)) && group.contains(&(right as u16)))
}

fn assertion_matches(assertion: &Assertion, input: &[char], position: usize) -> bool {
    match assertion {
        Assertion::StartText => position == 0,
        Assertion::EndText => position == input.len(),
        Assertion::StartLine { .. } => position == 0 || input.get(position - 1) == Some(&'\n'),
        Assertion::EndLine { .. } => position == input.len() || input.get(position) == Some(&'\n'),
        Assertion::EndTextIgnoreTrailingNewlines { .. } => {
            position == input.len()
                || (input.get(position) == Some(&'\n') && position + 1 == input.len())
        }
        _ => false,
    }
}
