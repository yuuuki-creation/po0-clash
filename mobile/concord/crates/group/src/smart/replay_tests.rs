//! Deterministic replay of synthetic workloads against the smart state machine, with the time injected and
//! every outcome drawn from a hash of the node, the connection and the seed, so two revisions see the same
//! world. `cargo test -p concord-group smart::replay -- --ignored --nocapture` prints the comparison table.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};
use std::fmt::Write as _;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use super::flow::FlowRef;
use super::tests::{base, names, settings};
use super::*;
use crate::TestUrl;
use crate::group::Members;
use crate::health::{History, NodeHealth, ProbeResult};

const DIAL_BUDGET: u64 = 5_000;
const RETRY_COST: u64 = 5_000;
const CLIENT_PATIENCE: u64 = 10_000;
const ATTEMPTS: usize = 5;
const PROBE_EVERY: u64 = 300_000;
const HOUR: u64 = 3_600_000;
/// Off the hour, when a site's latency history starts over.
const DEGRADED: u64 = HOUR + HOUR / 2;

fn mix(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

/// A uniform draw in [0, 1) that depends only on its keys.
fn draw(seed: u64, a: u64, b: u64, c: u64) -> f64 {
    let bits = mix(seed ^ mix(a ^ mix(b ^ mix(c))));
    (bits >> 11) as f64 / (1u64 << 53) as f64
}

fn jitter(ms: u64, u: f64) -> u64 {
    (ms as f64 * (0.9 + 0.2 * u)) as u64
}

#[derive(Clone, Copy)]
enum Dial {
    After(u64),
    Refused(u64),
    Hang,
}

#[derive(Clone, Copy)]
enum Reply {
    After(u64),
    Reset(u64),
}

/// What one attempt through `node` to `site` at `t` would meet. `u` and `v` are the attempt's own draws.
#[derive(Clone, Copy)]
struct At {
    node: usize,
    site: u64,
    t: u64,
    u: f64,
    v: f64,
}

struct Scenario {
    name: &'static str,
    nodes: usize,
    hours: u64,
    /// The site of a connection, from its uniform draws.
    site: fn(f64, f64, u64) -> u64,
    udp_share: f64,
    probe: fn(node: usize, t: u64, u: f64) -> Option<u16>,
    dial: fn(At) -> Dial,
    reply: fn(At) -> Reply,
    udp: fn(At) -> Dial,
    /// The local network is down: nothing corroborates a failure.
    outage: fn(t: u64) -> bool,
}

/// Mostly revisits of 200 sites, skewed to the first of them, with one connection in five to a site never
/// seen before.
fn browsing(u: f64, v: f64, conn: u64) -> u64 {
    if u < 0.2 {
        1_000_000 + conn
    } else {
        (v * v * 200.0) as u64
    }
}

fn long_tail(u: f64, v: f64, _: u64) -> u64 {
    if u < 0.7 {
        (v * 50.0) as u64
    } else {
        50 + (v * 7950.0) as u64
    }
}

fn plain_reply(at: At) -> Reply {
    Reply::After(jitter(60, at.v))
}

fn udp_ok(at: At) -> Dial {
    Dial::After(jitter(10, at.u))
}

fn up(_: u64) -> bool {
    false
}

fn two(node: usize, a: u64, b: u64) -> u64 {
    if node == 0 { a } else { b }
}

fn steady(at: At, a: u64, b: u64) -> Dial {
    Dial::After(jitter(two(at.node, a, b), at.u))
}

fn scenario(name: &'static str) -> Scenario {
    Scenario {
        name,
        nodes: 2,
        hours: 6,
        site: browsing,
        udp_share: 0.0,
        probe: |node, _, _| Some(two(node, 40, 75) as u16),
        dial: |at| steady(at, 45, 75),
        reply: plain_reply,
        udp: udp_ok,
        outage: up,
    }
}

fn far_site(site: u64) -> bool {
    mix(site) % 10 < 3
}

fn scenarios() -> Vec<Scenario> {
    let mut all = Vec::new();
    all.push(Scenario {
        dial: |at| {
            if at.node == 0 && at.v < 0.2 {
                Dial::After(jitter(1200, at.u))
            } else {
                steady(at, 50, 75)
            }
        },
        ..scenario("S1 间歇尾延 20%")
    });
    all.push(Scenario {
        dial: |at| {
            if at.node == 0 && at.v < 0.2 {
                Dial::After(jitter(800, at.u))
            } else {
                steady(at, 50, 75)
            }
        },
        ..scenario("S1c 间歇尾延 20%，低于重拨预算")
    });
    all.push(Scenario {
        probe: |node, _, _| Some(two(node, 40, 55) as u16),
        dial: |at| steady(at, 110, 60),
        ..scenario("S2 温和虚快 2.75R")
    });
    all.push(Scenario {
        probe: |node, _, _| Some(two(node, 30, 80) as u16),
        dial: |at| {
            if far_site(at.site) {
                steady(at, 450, 120)
            } else {
                steady(at, 50, 80)
            }
        },
        ..scenario("S3 初始站点错配")
    });
    all.push(Scenario {
        nodes: 20,
        probe: |node, _, _| {
            Some(if node < 2 {
                40 + node as u16 * 5
            } else {
                90 + node as u16
            })
        },
        dial: |at| {
            let ms = match at.node {
                0 | 1 if at.t >= HOUR => 600,
                0 => 45,
                1 => 50,
                node => 90 + node as u64,
            };
            Dial::After(jitter(ms, at.u))
        },
        ..scenario("S4 前二同劣化")
    });
    all.push(Scenario {
        probe: |node, t, u| {
            if node == 0 && (2 * HOUR..5 * HOUR).contains(&t) {
                (u >= 0.12).then_some(260)
            } else {
                Some(two(node, 35, 65) as u16)
            }
        },
        dial: |at| {
            if at.node == 0 && (2 * HOUR..5 * HOUR).contains(&at.t) {
                if at.v < 0.12 {
                    Dial::Hang
                } else {
                    Dial::After(jitter(260, at.u))
                }
            } else {
                steady(at, 35, 65)
            }
        },
        hours: 8,
        ..scenario("S5 晚高峰")
    });
    all.push(Scenario {
        nodes: 3,
        site: long_tail,
        probe: |node, _, _| Some(50 + node as u16 * 10),
        dial: |at| Dial::After(jitter(55 + at.node as u64 * 10, at.u)),
        ..scenario("S6 长尾 8000 站")
    });
    all.push(Scenario {
        probe: |node, _, _| Some(two(node, 60, 110) as u16),
        dial: |at| steady(at, 5, 10),
        reply: |at| {
            let ms = match at.node {
                0 if at.t >= DEGRADED => 700,
                0 => 60,
                _ => 110,
            };
            Reply::After(jitter(ms, at.v))
        },
        ..scenario("S7 懒握手出口劣化")
    });
    all.push(Scenario {
        probe: |node, _, _| Some(two(node, 60, 110) as u16),
        dial: |at| steady(at, 5, 10),
        reply: |at| Reply::After(jitter(two(at.node, 700, 110), at.v)),
        ..scenario("S7b 懒握手出口自始慢")
    });
    all.push(Scenario {
        reply: |at| {
            if at.node == 0 && at.t >= HOUR && at.u < 0.3 {
                Reply::Reset(50)
            } else {
                plain_reply(at)
            }
        },
        ..scenario("S8 首响前断连 30%")
    });
    all.push(Scenario {
        udp_share: 0.4,
        udp: |at| {
            if at.node == 0 {
                Dial::Refused(30)
            } else {
                udp_ok(at)
            }
        },
        ..scenario("S9 UDP 关联失败")
    });
    all.push(Scenario {
        dial: |at| {
            if at.node == 0 && at.t % HOUR < 4_000 {
                Dial::After(900)
            } else {
                steady(at, 45, 75)
            }
        },
        ..scenario("S10a 每小时单次尖峰")
    });
    all.push(Scenario {
        dial: |at| {
            let drift = if at.t >= HOUR { 2 } else { 1 };
            steady(at, 45 * drift, 75 * drift)
        },
        ..scenario("S10b 全网 2 倍漂移")
    });
    all.push(Scenario {
        dial: |at| {
            let base = if far_site(at.site) { 300 } else { 0 };
            steady(at, base + 45, base + 75)
        },
        ..scenario("S10c 30% 远站，各节点同远")
    });
    all.push(Scenario {
        probe: |node, t, _| {
            (!(2 * HOUR..2 * HOUR + 120_000).contains(&t)).then_some(two(node, 40, 75) as u16)
        },
        dial: |at| {
            if (2 * HOUR..2 * HOUR + 120_000).contains(&at.t) {
                Dial::Hang
            } else {
                steady(at, 45, 75)
            }
        },
        outage: |t| (2 * HOUR..2 * HOUR + 120_000).contains(&t),
        ..scenario("S10d 本地断网 2 分钟")
    });
    all.push(Scenario {
        probe: |node, _, u| {
            if node == 0 && u < 0.1 {
                Some(900)
            } else {
                Some(two(node, 40, 75) as u16)
            }
        },
        ..scenario("S10e 探测 10% 尖峰、实拨稳")
    });
    all.push(Scenario {
        probe: |node, _, u| {
            if node == 0 && u < 0.3 {
                Some(800)
            } else {
                Some(two(node, 40, 75) as u16)
            }
        },
        dial: |at| {
            if at.node == 0 && at.v < 0.3 {
                Dial::After(jitter(800, at.u))
            } else {
                steady(at, 45, 75)
            }
        },
        ..scenario("S1b 探测与实拨同有 30% 尾")
    });
    all.push(Scenario {
        reply: |at| {
            let far = if far_site(at.site) { 400 } else { 0 };
            Reply::After(jitter(60 + far + if at.v > 0.93 { 500 } else { 0 }, at.u))
        },
        ..scenario("S10f 远站首响、偶发源站慢")
    });
    all.push(Scenario {
        probe: |node, _, _| Some(two(node, 20, 60) as u16),
        dial: |at| steady(at, 600, 60),
        ..scenario("T1 探测虚快")
    });
    all.push(Scenario {
        probe: |node, _, _| Some(two(node, 20, 60) as u16),
        dial: |at| steady(at, 25, 60),
        reply: |at| {
            let ms = match (at.node, at.site < 10 && at.t >= DEGRADED) {
                (0, true) => 900,
                (0, false) => 50,
                _ => 80,
            };
            Reply::After(jitter(ms, at.v))
        },
        ..scenario("T2 部分站点持续慢")
    });
    all.push(Scenario {
        dial: |at| {
            if at.node == 0 && (2 * HOUR..2 * HOUR + 30_000).contains(&at.t) {
                Dial::Refused(5)
            } else {
                steady(at, 45, 75)
            }
        },
        ..scenario("T4 剔除与恢复")
    });
    all.push(Scenario {
        probe: |node, t, _| {
            (!(2 * HOUR..2 * HOUR + 600_000).contains(&t)).then_some(two(node, 40, 75) as u16)
        },
        dial: |at| {
            if (2 * HOUR..2 * HOUR + 600_000).contains(&at.t) {
                Dial::Hang
            } else {
                steady(at, 45, 75)
            }
        },
        outage: |t| (2 * HOUR..2 * HOUR + 600_000).contains(&t),
        ..scenario("T6 全部差 10 分钟")
    });
    all
}

struct Conn {
    started: u64,
    site: u64,
    site_key: Arc<str>,
    udp: bool,
    tried: Vec<Arc<str>>,
    node: usize,
    flow: u64,
    attempt_started: u64,
    uploaded: u64,
}

#[derive(Clone)]
enum Event {
    Arrive(u64),
    Probe(Option<Vec<usize>>),
    Arbitrated(u64, usize, Option<usize>),
    Connected(u64),
    Failed(u64, FailKind),
    Answered(u64),
    Reset(u64, bool),
}

#[derive(Default)]
struct Totals {
    waits: Vec<u64>,
    failed: u64,
    revisits: u64,
    switches: u64,
    bindings: u64,
}

struct Sim<'a> {
    scenario: &'a Scenario,
    seed: u64,
    state: Arc<SmartState>,
    names: &'a [Arc<str>],
    members: &'a Members,
    health: Vec<NodeHealth>,
    url: TestUrl,
    view: CandidateView<'a>,
    t0: Stamp,
    queue: BinaryHeap<Reverse<(u64, u64, usize)>>,
    events: Vec<Event>,
    conns: HashMap<u64, Conn>,
    last: HashMap<u64, usize>,
    probes: u64,
    totals: &'a mut Totals,
}

impl<'a> Sim<'a> {
    fn at(&self, t: u64) -> Stamp {
        self.t0.after(Duration::from_millis(t))
    }

    fn schedule(&mut self, t: u64, event: Event) {
        let slot = self.events.len();
        self.events.push(event);
        self.queue.push(Reverse((t, slot as u64, slot)));
    }

    fn act(&mut self, t: u64, actions: Actions) {
        let index = |name: &Arc<str>| self.names.iter().position(|n| n == name);
        let probe: Vec<usize> = actions.probe.iter().filter_map(index).collect();
        let arbitrate = actions.arbitrate.as_ref().and_then(|a| {
            Some((
                a.token,
                index(&a.suspect)?,
                a.witness.as_ref().and_then(index),
            ))
        });
        if !probe.is_empty() {
            self.schedule(t + 300, Event::Probe(Some(probe)));
        }
        if actions.probe_all {
            self.schedule(t + 300, Event::Probe(Some((0..self.names.len()).collect())));
        }
        if let Some((token, suspect, witness)) = arbitrate {
            self.schedule(t + 300, Event::Arbitrated(token, suspect, witness));
        }
    }

    fn test(&mut self, node: usize, t: u64) -> bool {
        self.probes += 1;
        let u = draw(self.seed, 7_000 + node as u64, t / 1000, 1);
        let result = (self.scenario.probe)(node, t, u);
        if let Some(health) = self.health.get(node) {
            health.record(
                History::Configured,
                &self.url,
                match result {
                    Some(delay) => ProbeResult::Completed {
                        delay,
                        matched: true,
                    },
                    None => ProbeResult::Failed,
                },
            );
        }
        result.is_some()
    }

    fn refresh(&mut self) {
        self.view = CandidateView::from_health_within(self.members, &self.health, &self.url, 0);
    }

    fn attempt(&mut self, id: u64, node: usize, t: u64) {
        let Some(conn) = self.conns.get_mut(&id) else {
            return;
        };
        conn.node = node;
        conn.attempt_started = t;
        conn.flow = self.state.flows.fetch_add(1, Ordering::Relaxed);
        let Some(name) = self.names.get(node).cloned() else {
            return;
        };
        conn.tried.push(name.clone());
        let n = conn.tried.len() as u64;
        let at = At {
            node,
            site: conn.site,
            t,
            u: draw(self.seed, id, node as u64, 10 + n),
            v: draw(self.seed, id, node as u64, 20 + n),
        };
        let overall = conn.started + DIAL_BUDGET;
        let last = conn.tried.len() >= ATTEMPTS.min(self.names.len());
        let budget = (!last && !conn.udp)
            .then(|| self.state.connect_budget(&name))
            .flatten()
            .map_or(overall, |b| overall.min(t + b.as_millis() as u64));
        let dial = if conn.udp {
            (self.scenario.udp)(at)
        } else {
            (self.scenario.dial)(at)
        };
        let (when, event) = match dial {
            Dial::After(ms) if t + ms <= budget => (t + ms, Event::Connected(id)),
            Dial::Refused(ms) => (t + ms, Event::Failed(id, FailKind::Refused)),
            Dial::After(_) | Dial::Hang => (budget, Event::Failed(id, FailKind::Timeout)),
        };
        self.schedule(when, event);
    }

    fn done(&mut self, id: u64, t: u64, failed: bool) {
        if let Some(conn) = self.conns.remove(&id) {
            let wait = t - conn.started + if failed { RETRY_COST } else { 0 };
            self.totals.waits.push(wait);
            self.totals.failed += u64::from(failed);
        }
    }

    fn arrive(&mut self, id: u64, t: u64) {
        let udp = draw(self.seed, id, 0, 3) < self.scenario.udp_share;
        let site = (self.scenario.site)(draw(self.seed, id, 0, 1), draw(self.seed, id, 0, 2), id);
        let site_key: Arc<str> = Arc::from(format!("s{site}.test"));
        let key = (!udp).then_some(&*site_key);
        let (node, actions) = self.state.pick(self.at(t), key, &self.view, None, true);
        self.act(t, actions);
        if !udp {
            match self.last.insert(site, node) {
                Some(previous) => {
                    self.totals.revisits += 1;
                    self.totals.switches += u64::from(previous != node);
                    self.totals.bindings += u64::from(previous != node);
                }
                None => self.totals.bindings += 1,
            }
        }
        self.conns.insert(
            id,
            Conn {
                started: t,
                site,
                site_key,
                udp,
                tried: Vec::new(),
                node,
                flow: 0,
                attempt_started: t,
                uploaded: 0,
            },
        );
        self.attempt(id, node, t);
    }

    fn connected(&mut self, id: u64, t: u64) {
        let now = self.at(t);
        let Some(conn) = self.conns.get_mut(&id) else {
            return;
        };
        if conn.udp {
            self.done(id, t, false);
            return;
        }
        let Some(name) = self.names.get(conn.node).cloned() else {
            return;
        };
        conn.uploaded = t;
        let elapsed = Duration::from_millis(t - conn.attempt_started);
        self.state
            .dial_succeeded(now, &name, Some((&conn.site_key, conn.flow)), elapsed);
        let flow = FlowRef {
            id: conn.flow,
            node: &name,
            site: &conn.site_key,
            tls: true,
            upload_at: Some(now),
        };
        self.state.flow_uploaded(&flow, now);
        let at = At {
            node: conn.node,
            site: conn.site,
            t,
            u: draw(self.seed, id, conn.node as u64, 30),
            v: draw(self.seed, id, conn.node as u64, 40),
        };
        match (self.scenario.reply)(at) {
            Reply::After(ms) if ms < CLIENT_PATIENCE => self.schedule(t + ms, Event::Answered(id)),
            Reply::After(_) => self.schedule(t + CLIENT_PATIENCE, Event::Reset(id, true)),
            Reply::Reset(ms) => self.schedule(t + ms, Event::Reset(id, false)),
        }
    }

    fn failed(&mut self, id: u64, kind: FailKind, t: u64) {
        let now = self.at(t);
        let Some(conn) = self.conns.get(&id) else {
            return;
        };
        let Some(name) = self.names.get(conn.node).cloned() else {
            return;
        };
        let corroborated = !(self.scenario.outage)(t);
        let site = (!conn.udp).then(|| conn.site_key.clone());
        let elapsed = Duration::from_millis(t - conn.attempt_started);
        let tried = conn.tried.clone();
        let again = !conn.udp && tried.len() < ATTEMPTS && t < conn.started + DIAL_BUDGET;
        let actions =
            self.state
                .dial_failed(now, &name, site.as_deref(), kind, elapsed, corroborated);
        self.act(t, actions);
        let next = again
            .then(|| self.state.retry_order(now, &self.view, &tried))
            .and_then(|order| order.first().copied());
        match next {
            Some(node) => self.attempt(id, node, t),
            None => self.done(id, t, true),
        }
    }

    fn ended(&mut self, id: u64, t: u64, gave_up: bool) {
        let now = self.at(t);
        let Some(conn) = self.conns.get(&id) else {
            return;
        };
        let Some(name) = self.names.get(conn.node).cloned() else {
            return;
        };
        let open = Duration::from_millis(t - conn.uploaded);
        let flow = FlowRef {
            id: conn.flow,
            node: &name,
            site: &conn.site_key,
            tls: true,
            upload_at: Some(self.at(conn.uploaded)),
        };
        let end = FlowEnd {
            download: 0,
            remote_first: None,
            cancelled: gave_up,
            remote_failed: (!gave_up).then_some(open),
        };
        let actions = self.state.flow_ended(&flow, now, false, &end);
        self.act(t, actions);
        self.done(id, t, true);
    }

    fn answered(&mut self, id: u64, t: u64) {
        let Some(conn) = self.conns.get(&id) else {
            return;
        };
        let Some(name) = self.names.get(conn.node).cloned() else {
            return;
        };
        let flow = FlowRef {
            id: conn.flow,
            node: &name,
            site: &conn.site_key,
            tls: true,
            upload_at: Some(self.at(conn.uploaded)),
        };
        let elapsed = Duration::from_millis(t - conn.uploaded);
        let actions = self.state.flow_answered(&flow, self.at(t), Some(elapsed));
        self.act(t, actions);
        self.done(id, t, false);
    }

    fn run(&mut self) {
        while let Some(Reverse((t, _, slot))) = self.queue.pop() {
            let Some(event) = self.events.get(slot).cloned() else {
                continue;
            };
            match event {
                Event::Arrive(id) => self.arrive(id, t),
                Event::Probe(which) => {
                    let periodic = which.is_none();
                    let nodes = which.unwrap_or_else(|| (0..self.names.len()).collect());
                    let results: Vec<(Arc<str>, bool)> = nodes
                        .into_iter()
                        .filter_map(|node| {
                            let ok = self.test(node, t);
                            Some((self.names.get(node)?.clone(), ok))
                        })
                        .collect();
                    let actions = self.state.probe_round(self.at(t), &results);
                    self.refresh();
                    self.act(t, actions);
                    if periodic && t + PROBE_EVERY < self.scenario.hours * HOUR {
                        self.schedule(t + PROBE_EVERY, Event::Probe(None));
                    }
                }
                Event::Arbitrated(token, suspect, witness) => {
                    let suspect_ok = self.test(suspect, t);
                    let witness_ok = witness.is_some_and(|node| self.test(node, t));
                    self.refresh();
                    let actions = self
                        .state
                        .arbitrated(self.at(t), token, suspect_ok, witness_ok);
                    self.act(t, actions);
                }
                Event::Connected(id) => self.connected(id, t),
                Event::Failed(id, kind) => self.failed(id, kind, t),
                Event::Answered(id) => self.answered(id, t),
                Event::Reset(id, gave_up) => self.ended(id, t, gave_up),
            }
        }
    }
}

fn replay(scenario: &Scenario, seeds: u64) -> Totals {
    let mut totals = Totals::default();
    let list: Vec<String> = (0..scenario.nodes).map(|i| format!("n{i:02}")).collect();
    let names = names(&list.iter().map(String::as_str).collect::<Vec<_>>());
    let members = Members::for_test(&names, &vec![1.0; names.len()]);
    // The state compares member names by pointer, as the flows of a real chain carry them.
    let names: Vec<Arc<str>> = members.nodes().iter().map(|n| n.name().clone()).collect();
    let url = TestUrl::new("http://probe.test/").unwrap();
    for seed in 1..=seeds {
        let health: Vec<NodeHealth> = names.iter().map(|_| NodeHealth::default()).collect();
        let view = CandidateView::from_health_within(&members, &health, &url, 0);
        let mut sim = Sim {
            scenario,
            seed,
            state: SmartState::new(settings()),
            names: &names,
            members: &members,
            health,
            url: url.clone(),
            view,
            t0: base(),
            queue: BinaryHeap::new(),
            events: Vec::new(),
            conns: HashMap::new(),
            last: HashMap::new(),
            probes: 0,
            totals: &mut totals,
        };
        sim.schedule(0, Event::Probe(None));
        let mut t = 1_000;
        let mut id = 0;
        while t < scenario.hours * HOUR {
            sim.schedule(t, Event::Arrive(id));
            id += 1;
            t += 1_000 + (draw(seed, id, 0, 4) * 6_000.0) as u64;
        }
        sim.run();
    }
    totals
}

fn percentile(sorted: &[u64], p: usize) -> u64 {
    let rank = (sorted.len() * p).div_ceil(100);
    sorted.get(rank.saturating_sub(1)).copied().unwrap_or(0)
}

fn row(out: &mut String, scenario: &Scenario, mut totals: Totals) {
    totals.waits.sort_unstable();
    let n = totals.waits.len();
    let mean = totals.waits.iter().sum::<u64>() as f64 / n as f64;
    let _ = writeln!(
        out,
        "| {} | {} | {} | {} | {:.0} | {:.2}% | {:.2} | {:.1} |",
        scenario.name,
        n,
        percentile(&totals.waits, 50),
        percentile(&totals.waits, 90),
        mean,
        100.0 * totals.failed as f64 / n as f64,
        1000.0 * totals.switches as f64 / totals.revisits.max(1) as f64,
        (totals.revisits + totals.bindings - totals.switches) as f64
            / totals.bindings.max(1) as f64,
    );
}

#[test]
fn a_replay_is_reproducible() {
    let all = scenarios();
    let mut short = scenario("short");
    short.hours = 1;
    short.dial = all.first().unwrap().dial;
    let (a, b) = (replay(&short, 1), replay(&short, 1));
    assert!(!a.waits.is_empty());
    assert_eq!(a.waits, b.waits);
    assert_eq!(a.switches, b.switches);
}

#[test]
#[ignore = "prints the synthetic comparison table"]
fn report() {
    let filter = std::env::var("SMART_REPLAY").unwrap_or_default();
    let mut out = String::from(
        "| 场景 | 连接 | p50 ms | p90 ms | 均值 ms | 失败 | 同站切换/千次回访 | 平均停留（连接数） |\n|---|---:|---:|---:|---:|---:|---:|---:|\n",
    );
    for scenario in scenarios()
        .iter()
        .filter(|s| filter.is_empty() || filter.split(',').any(|f| s.name.starts_with(f)))
    {
        row(&mut out, scenario, replay(scenario, 12));
    }
    println!("{out}");
}
