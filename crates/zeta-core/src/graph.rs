//! Graph document: the serialised pipeline an LLM reads and writes and the GUI renders.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::stage::StageRegistry;
use crate::types::StreamKind;

macro_rules! string_id {
    ($name:ident) => {
        #[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
        pub struct $name(pub String);

        impl $name {
            /// Generate a fresh ULID-backed id.
            pub fn new() -> Self {
                Self(ulid::Ulid::generate().to_string())
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }
    };
}

string_id!(GraphId);
string_id!(NodeId);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(deny_unknown_fields)]
pub struct Node {
    pub id: NodeId,
    pub kind: String,
    pub params: serde_json::Value,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(deny_unknown_fields)]
pub struct Edge {
    pub from: NodeId,
    pub to: NodeId,
    pub kind: StreamKind,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(deny_unknown_fields)]
pub struct Graph {
    pub id: GraphId,
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
}

#[derive(Debug, Clone, PartialEq, thiserror::Error, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "cause", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(deny_unknown_fields)]
pub enum GraphError {
    // The variants' doc comments are schema descriptions, rendered into
    // docs/reference/errors.md (see `OpError`).
    /// Node `node` names a stage kind `kind` that the node does not have; `known` lists
    /// the stage kinds it has.
    #[error("unknown stage kind {kind:?} on node {node:?}; known: {known:?}")]
    UnknownStage {
        node: NodeId,
        kind: String,
        known: Vec<String>,
    },
    /// Edge `edge`, counted from 0, names a node that the graph does not have.
    #[error("edge {edge} references a missing node")]
    DanglingEdge { edge: usize },
    /// Edge `edge` carries the stream kind `got`, and its target takes `expected`.
    #[error("edge {edge} carries {got:?} but {expected:?} was expected")]
    TypeMismatch {
        edge: usize,
        expected: StreamKind,
        got: StreamKind,
    },
    /// The params of node `node` do not fit its stage kind; `reason` says why.
    #[error("bad params on node {node:?}: {reason}")]
    BadParams { node: NodeId, reason: String },
    /// Two nodes share the id `node`.
    #[error("node id {node:?} is used more than once")]
    DuplicateNode { node: NodeId },
    /// Node `node` has no edge into it, so it reads the source, but its stage kind does
    /// not take IQ.
    #[error("root node {node:?} must accept iq input")]
    RootNeedsIq { node: NodeId },
    /// The graph has no nodes.
    #[error("graph has no nodes")]
    Empty,
    /// The edges form a cycle.
    #[error("edges form a cycle")]
    Cycle,
}

/// The sinks a watch's `detect` node params `p` give every decoder it keeps, as the
/// nodes appended to it (each id its kind, `<kind>_<n>` for the n-th later one of that
/// kind), each with the name its errors carry: `sink` for one `{kind, params}`,
/// `sink[<i>]` in a list. `sondehub` is shorthand for
/// `sink: {kind: sink_sondehub, params: <it>}`; both at once is refused.
pub fn watch_sinks(p: &serde_json::Value) -> Result<Vec<(String, Node)>, String> {
    let given = |k: &str| p.get(k).filter(|v| !v.is_null());
    let entry = |name: String, e: &serde_json::Value| match e["kind"].as_str() {
        Some(kind) => Ok((
            name,
            kind.to_string(),
            e.get("params")
                .cloned()
                .unwrap_or_else(|| serde_json::json!({})),
        )),
        None => Err(format!("{name}.kind: a stage kind is required")),
    };
    let entries = match (given("sink"), given("sondehub")) {
        (Some(_), Some(_)) => {
            return Err(format!(
                "sink and sondehub: give one (sondehub is shorthand for sink: \
                 {{kind: {}, params: ...}})",
                crate::ops::SONDEHUB_STAGE
            ));
        }
        (None, Some(params)) => vec![(
            "sink".to_string(),
            crate::ops::SONDEHUB_STAGE.to_string(),
            params.clone(),
        )],
        (Some(serde_json::Value::Array(a)), None) => a
            .iter()
            .enumerate()
            .map(|(i, e)| entry(format!("sink[{i}]"), e))
            .collect::<Result<_, _>>()?,
        (Some(e), None) => vec![entry("sink".to_string(), e)?],
        (None, None) => Vec::new(),
    };
    let mut seen: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    Ok(entries
        .into_iter()
        .map(|(name, kind, params)| {
            let n = seen.entry(kind.clone()).or_default();
            let id = match *n {
                0 => kind.clone(),
                n => format!("{kind}_{n}"),
            };
            *n += 1;
            (
                name,
                Node {
                    id: NodeId(id),
                    kind,
                    params,
                },
            )
        })
        .collect())
}

/// A watch's sinks ([`watch_sinks`]), each checked: its `kind` a registered stage with
/// one `event` input and no outputs (`<name>.kind: ...`), its params as that stage checks
/// its own (`<name>.params.<field>: ...`).
fn check_sinks(p: &serde_json::Value, registry: &StageRegistry) -> Result<(), String> {
    for (name, n) in watch_sinks(p)? {
        let Some(spec) = registry.spec(&n.kind) else {
            return Err(format!("{name}.kind: {} stage not registered", n.kind));
        };
        if spec.inputs != [StreamKind::Event] || !spec.outputs.is_empty() {
            return Err(format!(
                "{name}.kind: {} is not a sink (a sink has one event input and no outputs)",
                n.kind
            ));
        }
        check_block(&format!("{name}.params"), &n.kind, &n.params, registry)?;
    }
    Ok(())
}

/// The `capture` params of a watch's `detect` node (the `on_unknown: capture` child's),
/// checked as the `burst_capture` stage would check its own: `capture.<field>: <error>`
/// (or `capture: <error>` when no field is named).
fn check_capture(params: &serde_json::Value, registry: &StageRegistry) -> Result<(), String> {
    check_block("capture", crate::ops::BURST_CAPTURE_STAGE, params, registry)
}

/// A `detect` node's policy block `block` holding stage `kind`'s params, checked against
/// that stage's schema and `check_params`, the errors named `<block>.<field>`.
fn check_block(
    block: &str,
    kind: &str,
    params: &serde_json::Value,
    registry: &StageRegistry,
) -> Result<(), String> {
    let Some(spec) = registry.spec(kind) else {
        return Err(format!("{block}: {kind} stage not registered"));
    };
    let named = |field: Option<String>, e: String| match field.filter(|f| !f.is_empty()) {
        Some(f) => format!("{block}.{f}: {e}"),
        None => format!("{block}: {e}"),
    };
    let schema =
        serde_json::to_value(&spec.params_schema).map_err(|e| named(None, e.to_string()))?;
    let validator = jsonschema::validator_for(&schema).map_err(|e| named(None, e.to_string()))?;
    if let Some(e) = validator.iter_errors(params).next() {
        let path = e.instance_path().to_string();
        return Err(named(
            Some(path.trim_start_matches('/').to_string()),
            e.to_string(),
        ));
    }
    registry.check_params(kind, params).map_err(|e| {
        // The stage's own messages name the field first (`field: ...` or `field ...`) or
        // in backticks.
        let field = e
            .split('`')
            .nth(1)
            .map(str::to_string)
            .or_else(|| {
                e.split_whitespace()
                    .next()
                    .map(|w| w.trim_end_matches(':').to_string())
            })
            .filter(|f| f.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'));
        named(field, e)
    })
}

/// Check kinds, params, endpoints, edge types, unique node ids, that every root accepts IQ
/// (or takes no input at all, as `stream_in`, which reads the bus itself), that there is
/// at least one node, and that the edges form no cycle, in that order.
pub fn validate(graph: &Graph, registry: &StageRegistry) -> Result<(), GraphError> {
    for n in &graph.nodes {
        let spec = registry
            .spec(&n.kind)
            .ok_or_else(|| GraphError::UnknownStage {
                node: n.id.clone(),
                kind: n.kind.clone(),
                known: registry.kinds(),
            })?;
        let bad = |reason: String| GraphError::BadParams {
            node: n.id.clone(),
            reason,
        };
        let schema = serde_json::to_value(&spec.params_schema).map_err(|e| bad(e.to_string()))?;
        let validator = jsonschema::validator_for(&schema).map_err(|e| bad(e.to_string()))?;
        if let Some(e) = validator.iter_errors(&n.params).next() {
            return Err(bad(e.to_string()));
        }
        registry.check_params(&n.kind, &n.params).map_err(bad)?;
        if n.kind == crate::ops::DETECT_STAGE {
            check_sinks(&n.params, registry).map_err(bad)?;
        }
        if n.kind == crate::ops::DETECT_STAGE
            && let Some(p) = n.params.get("capture").filter(|p| !p.is_null())
        {
            check_capture(p, registry).map_err(bad)?;
        }
    }
    let find = |id: &NodeId| graph.nodes.iter().find(|n| &n.id == id);
    let mut ends = Vec::with_capacity(graph.edges.len());
    for (i, e) in graph.edges.iter().enumerate() {
        match (find(&e.from), find(&e.to)) {
            (Some(f), Some(t)) => ends.push((f, t)),
            _ => return Err(GraphError::DanglingEdge { edge: i }),
        }
    }
    for (i, (e, (f, t))) in graph.edges.iter().zip(ends).enumerate() {
        // Kinds were all checked above, so both specs exist.
        let (fs, ts) = match (registry.spec(&f.kind), registry.spec(&t.kind)) {
            (Some(a), Some(b)) => (a, b),
            _ => continue,
        };
        let expected = if !fs.outputs.contains(&e.kind) {
            fs.outputs.first()
        } else if !ts.inputs.contains(&e.kind) {
            ts.inputs.first()
        } else {
            continue;
        };
        // A stage with no ports on the offending side still rejects the edge.
        let expected = expected.copied().unwrap_or(e.kind);
        return Err(GraphError::TypeMismatch {
            edge: i,
            expected,
            got: e.kind,
        });
    }
    let mut seen = std::collections::HashSet::new();
    if let Some(n) = graph.nodes.iter().find(|n| !seen.insert(&n.id)) {
        return Err(GraphError::DuplicateNode { node: n.id.clone() });
    }
    for n in &graph.nodes {
        if graph.edges.iter().any(|e| e.to == n.id) {
            continue;
        }
        let can_root = registry
            .spec(&n.kind)
            .is_some_and(|s| s.inputs.is_empty() || s.inputs.contains(&StreamKind::Iq));
        if !can_root {
            return Err(GraphError::RootNeedsIq { node: n.id.clone() });
        }
    }
    if graph.nodes.is_empty() {
        return Err(GraphError::Empty);
    }
    if has_cycle(graph) {
        return Err(GraphError::Cycle);
    }
    Ok(())
}

/// The node of `graph` whose event output carries its decoder's events: of the nodes with
/// an event output that are not a squelch demod ([`crate::ops::SQUELCH_STAGES`], whose
/// event output is its `squelch` stream), the one no other node but a sink consumes
/// first, then the deepest from the graph's roots, then the last in the graph's order.
/// With only squelch demods, the last of them; `None` for a graph with no event output.
pub fn decoder_event_node<'g>(graph: &'g Graph, registry: &StageRegistry) -> Option<&'g NodeId> {
    let pos = |id: &NodeId| graph.nodes.iter().position(|n| &n.id == id);
    let sink = |id: &NodeId| {
        pos(id).is_some_and(|i| {
            registry
                .spec(&graph.nodes[i].kind)
                .is_some_and(|s| s.outputs.is_empty())
        })
    };
    let terminal = |id: &NodeId| !graph.edges.iter().any(|e| &e.from == id && !sink(&e.to));
    // The longest path from a root to `id` (the graph is acyclic when validated).
    fn depth(g: &Graph, id: &NodeId, seen: usize) -> usize {
        if seen > g.nodes.len() {
            return seen;
        }
        g.edges
            .iter()
            .filter(|e| &e.to == id)
            .map(|e| 1 + depth(g, &e.from, seen + 1))
            .max()
            .unwrap_or(0)
    }
    let events: Vec<&Node> = graph
        .nodes
        .iter()
        .filter(|n| {
            registry
                .spec(&n.kind)
                .is_some_and(|s| s.outputs.contains(&StreamKind::Event))
        })
        .collect();
    events
        .iter()
        .filter(|n| !crate::ops::SQUELCH_STAGES.contains(&n.kind.as_str()))
        .max_by_key(|n| (terminal(&n.id), depth(graph, &n.id, 0), pos(&n.id)))
        .or(events.last())
        .map(|n| &n.id)
}

/// Append `sinks` (nodes of stages with an `event` input and no outputs) to `graph`, each
/// fed by the event output of its decoder ([`decoder_event_node`]). `Ok(false)`, the graph untouched, when `sinks` is empty or the graph
/// has no such node; the validation error, the graph untouched, when the graph with them
/// would not validate.
pub fn append_sinks(
    graph: &mut Graph,
    sinks: &[Node],
    registry: &StageRegistry,
) -> Result<bool, GraphError> {
    if sinks.is_empty() {
        return Ok(false);
    }
    let from = decoder_event_node(graph, registry);
    let Some(from) = from.cloned() else {
        return Ok(false);
    };
    let mut with = graph.clone();
    for s in sinks {
        with.nodes.push(s.clone());
        with.edges.push(Edge {
            from: from.clone(),
            to: s.id.clone(),
            kind: StreamKind::Event,
        });
    }
    validate(&with, registry)?;
    *graph = with;
    Ok(true)
}

/// `graph` without the nodes `sinks` names (by id) and the edges into them: what
/// [`append_sinks`] appended taken off again.
pub fn strip_sinks(graph: &Graph, sinks: &[Node]) -> Graph {
    let gone = |id: &NodeId| sinks.iter().any(|s| &s.id == id);
    Graph {
        id: graph.id.clone(),
        nodes: graph
            .nodes
            .iter()
            .filter(|n| !gone(&n.id))
            .cloned()
            .collect(),
        edges: graph
            .edges
            .iter()
            .filter(|e| !gone(&e.to) && !gone(&e.from))
            .cloned()
            .collect(),
    }
}

/// Whether `a` and `b` are the same pipeline whatever their graph and node ids: the same
/// node kinds and params in the same order, and the same edges (by node position and
/// stream kind, in any order).
pub fn same_pipeline(a: &Graph, b: &Graph) -> bool {
    if a.nodes.len() != b.nodes.len()
        || a.edges.len() != b.edges.len()
        || a.nodes
            .iter()
            .zip(&b.nodes)
            .any(|(x, y)| x.kind != y.kind || x.params != y.params)
    {
        return false;
    }
    let edges = |g: &Graph| {
        let at = |id: &NodeId| g.nodes.iter().position(|n| &n.id == id);
        let mut v: Vec<_> = g
            .edges
            .iter()
            .map(|e| (at(&e.from), at(&e.to), format!("{:?}", e.kind)))
            .collect();
        v.sort();
        v
    };
    edges(a) == edges(b)
}

/// Kahn's algorithm: the edges form a cycle if some node never reaches
/// in-degree zero. Node ids are unique and every edge endpoint exists.
fn has_cycle(graph: &Graph) -> bool {
    use std::collections::HashMap;
    let mut indegree: HashMap<&NodeId, usize> = graph.nodes.iter().map(|n| (&n.id, 0)).collect();
    for e in &graph.edges {
        *indegree.entry(&e.to).or_default() += 1;
    }
    let mut ready: Vec<&NodeId> = indegree
        .iter()
        .filter(|(_, d)| **d == 0)
        .map(|(n, _)| *n)
        .collect();
    let mut done = 0;
    while let Some(n) = ready.pop() {
        done += 1;
        for e in graph.edges.iter().filter(|e| &e.from == n) {
            let d = indegree.get_mut(&e.to).expect("endpoint exists");
            *d -= 1;
            if *d == 0 {
                ready.push(&e.to);
            }
        }
    }
    done < indegree.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stage::{Backend, PassthroughStage, Stage, StageRegistry, StageSpec};
    use crate::types::StreamKind;
    use std::sync::Arc;

    fn registry() -> StageRegistry {
        let mut r = StageRegistry::new();
        r.register(Arc::new(PassthroughStage::new()));
        r
    }

    fn node(id: &str, kind: &str, params: serde_json::Value) -> Node {
        Node {
            id: NodeId(id.into()),
            kind: kind.into(),
            params,
        }
    }

    #[test]
    fn same_pipeline_ignores_ids_only() {
        let g = |ids: [&str; 3], kind: &str, edge_kind: StreamKind| Graph {
            id: GraphId(ids[0].into()),
            nodes: vec![
                node(ids[1], "passthrough", serde_json::json!({"kind": kind})),
                node(ids[2], "passthrough", serde_json::json!({"kind": kind})),
            ],
            edges: vec![Edge {
                from: NodeId(ids[1].into()),
                to: NodeId(ids[2].into()),
                kind: edge_kind,
            }],
        };
        let a = g(["g1", "a", "b"], "iq", StreamKind::Iq);
        assert!(same_pipeline(
            &a,
            &g(["g2", "x", "y"], "iq", StreamKind::Iq)
        ));
        assert!(!same_pipeline(
            &a,
            &g(["g1", "a", "b"], "audio", StreamKind::Iq)
        ));
        assert!(!same_pipeline(
            &a,
            &g(["g1", "a", "b"], "iq", StreamKind::Audio)
        ));
        let mut reversed = a.clone();
        reversed.edges[0] = Edge {
            from: NodeId("b".into()),
            to: NodeId("a".into()),
            kind: StreamKind::Iq,
        };
        assert!(!same_pipeline(&a, &reversed));
        let mut more = a.clone();
        more.nodes
            .push(node("c", "passthrough", serde_json::json!({"kind": "iq"})));
        assert!(!same_pipeline(&a, &more));
    }

    #[test]
    fn graph_roundtrips_json() {
        let g = Graph {
            id: GraphId("g1".into()),
            nodes: vec![
                node("a", "passthrough", serde_json::json!({"kind": "iq"})),
                node("b", "passthrough", serde_json::json!({"kind": "iq"})),
            ],
            edges: vec![Edge {
                from: NodeId("a".into()),
                to: NodeId("b".into()),
                kind: StreamKind::Iq,
            }],
        };
        let j = serde_json::to_string(&g).unwrap();
        assert_eq!(serde_json::from_str::<Graph>(&j).unwrap(), g);
        assert!(validate(&g, &registry()).is_ok());
        let bad = j.replace("\"nodes\"", "\"extra\":1,\"nodes\"");
        assert!(serde_json::from_str::<Graph>(&bad).is_err());
    }

    #[test]
    fn unknown_stage_kind_is_rejected_by_name() {
        let g = Graph {
            id: GraphId::new(),
            nodes: vec![node("a", "nope", serde_json::json!({}))],
            edges: vec![],
        };
        match validate(&g, &registry()) {
            Err(GraphError::UnknownStage { kind, known, .. }) => {
                assert_eq!(kind, "nope");
                assert_eq!(known, vec!["passthrough".to_string()]);
            }
            other => panic!("{other:?}"),
        }
    }

    struct Fixed(StageSpec);
    #[async_trait::async_trait]
    impl Stage for Fixed {
        fn spec(&self) -> &StageSpec {
            &self.0
        }
        fn backend(&self) -> Backend {
            Backend::Cpu
        }
        async fn run(
            &self,
            _: serde_json::Value,
            _: Vec<tokio::sync::broadcast::Receiver<crate::stream::Frame>>,
            _: Vec<crate::types::StreamId>,
            _: Arc<crate::stream::StreamBus>,
            _: tokio_util::sync::CancellationToken,
            _: crate::stage::StageContext,
        ) -> Result<(), crate::stage::StageError> {
            Ok(())
        }
    }

    fn fixed(kind: &'static str, i: StreamKind, o: StreamKind) -> Arc<Fixed> {
        Arc::new(Fixed(StageSpec {
            kind,
            inputs: vec![i],
            outputs: vec![o],
            params_schema: schemars::json_schema!({"type": "object"}),
        }))
    }

    #[test]
    fn edge_type_mismatch_is_rejected() {
        let mut r = registry();
        r.register(fixed("iq_out", StreamKind::Text, StreamKind::Iq));
        r.register(fixed("audio_in", StreamKind::Audio, StreamKind::Text));
        let g = Graph {
            id: GraphId::new(),
            nodes: vec![
                node("a", "iq_out", serde_json::json!({})),
                node("b", "audio_in", serde_json::json!({})),
            ],
            edges: vec![Edge {
                from: NodeId("a".into()),
                to: NodeId("b".into()),
                kind: StreamKind::Iq,
            }],
        };
        assert_eq!(
            validate(&g, &r),
            Err(GraphError::TypeMismatch {
                edge: 0,
                expected: StreamKind::Audio,
                got: StreamKind::Iq
            })
        );
        // `from` lacking the kind reports its first output.
        let g2 = Graph {
            edges: vec![Edge {
                from: NodeId("a".into()),
                to: NodeId("b".into()),
                kind: StreamKind::Audio,
            }],
            ..g.clone()
        };
        assert_eq!(
            validate(&g2, &r),
            Err(GraphError::TypeMismatch {
                edge: 0,
                expected: StreamKind::Iq,
                got: StreamKind::Audio
            })
        );
    }

    #[test]
    fn edge_to_stage_with_no_ports_is_mismatch() {
        let mut r = registry();
        r.register(Arc::new(Fixed(StageSpec {
            kind: "sink_only",
            inputs: vec![],
            outputs: vec![],
            params_schema: schemars::json_schema!({"type": "object"}),
        })));
        let n = |id, k| node(id, k, serde_json::json!({}));
        let mk = |from: &str, to: &str| Graph {
            id: GraphId::new(),
            nodes: vec![
                node("p", "passthrough", serde_json::json!({"kind": "iq"})),
                n("s", "sink_only"),
            ],
            edges: vec![Edge {
                from: NodeId(from.into()),
                to: NodeId(to.into()),
                kind: StreamKind::Iq,
            }],
        };
        let want = Err(GraphError::TypeMismatch {
            edge: 0,
            expected: StreamKind::Iq,
            got: StreamKind::Iq,
        });
        assert_eq!(validate(&mk("s", "p"), &r), want);
        assert_eq!(validate(&mk("p", "s"), &r), want);
    }

    #[test]
    fn bad_params_and_dangling_edges_are_rejected() {
        let r = registry();
        let g = Graph {
            id: GraphId::new(),
            nodes: vec![node(
                "a",
                "passthrough",
                serde_json::json!({"kind": "Nope"}),
            )],
            edges: vec![],
        };
        assert!(matches!(
            validate(&g, &r),
            Err(GraphError::BadParams { .. })
        ));
        let g = Graph {
            id: GraphId::new(),
            nodes: vec![node("a", "passthrough", serde_json::json!({"kind": "iq"}))],
            edges: vec![Edge {
                from: NodeId("a".into()),
                to: NodeId("z".into()),
                kind: StreamKind::Iq,
            }],
        };
        assert_eq!(validate(&g, &r), Err(GraphError::DanglingEdge { edge: 0 }));
    }

    fn edge(from: &str, to: &str) -> Edge {
        Edge {
            from: NodeId(from.into()),
            to: NodeId(to.into()),
            kind: StreamKind::Iq,
        }
    }

    fn iq(id: &str) -> Node {
        node(id, "passthrough", serde_json::json!({"kind": "iq"}))
    }

    #[test]
    fn duplicate_node_ids_are_rejected() {
        let g = Graph {
            id: GraphId::new(),
            nodes: vec![iq("a"), iq("b"), iq("a")],
            edges: vec![edge("a", "b")],
        };
        assert_eq!(
            validate(&g, &registry()),
            Err(GraphError::DuplicateNode {
                node: NodeId("a".into())
            })
        );
    }

    #[test]
    fn root_node_without_iq_input_is_rejected() {
        let mut r = registry();
        r.register(fixed("audio_only", StreamKind::Audio, StreamKind::Audio));
        let g = Graph {
            id: GraphId::new(),
            nodes: vec![node("a", "audio_only", serde_json::json!({}))],
            edges: vec![],
        };
        assert_eq!(
            validate(&g, &r),
            Err(GraphError::RootNeedsIq {
                node: NodeId("a".into())
            })
        );
    }

    #[test]
    fn a_root_taking_no_input_is_accepted() {
        let mut r = registry();
        r.register(Arc::new(Fixed(StageSpec {
            kind: "bus_reader",
            inputs: vec![],
            outputs: vec![StreamKind::Audio],
            params_schema: schemars::json_schema!({"type": "object"}),
        })));
        let g = Graph {
            id: GraphId::new(),
            nodes: vec![node("a", "bus_reader", serde_json::json!({}))],
            edges: vec![],
        };
        assert_eq!(validate(&g, &r), Ok(()));
    }

    #[test]
    fn empty_graph_is_rejected() {
        let g = Graph {
            id: GraphId::new(),
            nodes: vec![],
            edges: vec![],
        };
        assert_eq!(validate(&g, &registry()), Err(GraphError::Empty));
    }

    #[test]
    fn cycles_are_rejected() {
        let r = registry();
        let mk = |edges| Graph {
            id: GraphId::new(),
            nodes: vec![iq("a"), iq("b"), iq("c")],
            edges,
        };
        let ring = mk(vec![edge("a", "b"), edge("b", "c"), edge("c", "b")]);
        assert_eq!(validate(&ring, &r), Err(GraphError::Cycle));
        assert_eq!(
            validate(&mk(vec![edge("a", "a")]), &r),
            Err(GraphError::Cycle)
        );
        let chain = mk(vec![edge("a", "b"), edge("b", "c"), edge("a", "c")]);
        assert_eq!(validate(&chain, &r), Ok(()));
    }
}
