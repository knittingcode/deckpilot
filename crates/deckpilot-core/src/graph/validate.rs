//! Structural and semantic checks of a workflow graph. They run before a
//! graph is saved and again before every run, so a graph that became
//! invalid (a module was disabled, an action deleted) is never executed.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::mapping::{convert, is_value_key};
use super::{
    ErrorPolicy, GRAPH_VERSION, MAX_DELAY_MS, MAX_LOOP_ITERATIONS, MAX_NESTING, MAX_NODES,
    MAX_RETRIES, MAX_TIMEOUT_MS, MAX_WORKFLOW_VALUES, Mapping, NodeId, NodeKind, Port, Predicate,
    Reference, VARIABLES_NODE, ValueKind, WorkflowGraph, WorkflowInput, WorkflowOutput,
    WorkflowVariable,
};
use crate::variables::{VariableDefinition, VariableRef, VariableType};
use crate::{ActionRegistry, ParameterKind, Profile, Workflow, WorkflowId};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum IssueSeverity {
    /// Prevents saving and running.
    Error,
    /// Worth fixing; does not prevent running.
    Warning,
}

/// A problem, attached to a node where there is one, so that the editor can
/// show it on the node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphIssue {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<NodeId>,
    pub severity: IssueSeverity,
    pub message: String,
    /// [`crate::CONFIGURATION_INCOMPLETE`]: a required parameter of the
    /// node (`parameter`) has no value. Still an error, so the graph does
    /// not run, but saving the workflow does not refuse it. Not sent
    /// otherwise, so older readers see the issue as before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parameter: Option<String>,
}

impl GraphIssue {
    pub(crate) fn error(node: Option<&NodeId>, message: impl Into<String>) -> Self {
        Self {
            node: node.cloned(),
            severity: IssueSeverity::Error,
            message: message.into(),
            code: None,
            parameter: None,
        }
    }

    fn warning(node: Option<&NodeId>, message: impl Into<String>) -> Self {
        Self {
            node: node.cloned(),
            severity: IssueSeverity::Warning,
            message: message.into(),
            code: None,
            parameter: None,
        }
    }

    /// An error with a stable code (`GraphIssue::code`).
    fn coded(node: Option<&NodeId>, code: &str, message: impl Into<String>) -> Self {
        Self {
            code: Some(code.to_owned()),
            ..Self::error(node, message)
        }
    }

    /// A warning with a stable code.
    fn coded_warning(node: Option<&NodeId>, code: &str, message: impl Into<String>) -> Self {
        Self {
            code: Some(code.to_owned()),
            ..Self::warning(node, message)
        }
    }

    /// A required parameter of `node` has no value.
    fn incomplete(node: &NodeId, parameter: &str, message: impl Into<String>) -> Self {
        Self {
            code: Some(crate::CONFIGURATION_INCOMPLETE.to_owned()),
            parameter: Some(parameter.to_owned()),
            ..Self::error(Some(node), message)
        }
    }
}

struct Checker<'a> {
    graph: &'a WorkflowGraph,
    profile: &'a Profile,
    registry: &'a ActionRegistry,
    issues: Vec<GraphIssue>,
    /// Ancestors of each node (nodes on some path from the trigger to it).
    ancestors: BTreeMap<&'a NodeId, BTreeSet<&'a NodeId>>,
    /// The owning workflow's declared inputs and outputs.
    inputs: &'a [WorkflowInput],
    outputs: &'a [WorkflowOutput],
    variables: &'a [WorkflowVariable],
    /// Shared variable definitions, when the caller knows them; otherwise
    /// `shared.` references are checked when they are resolved.
    shared: Option<&'a [VariableDefinition]>,
    /// The owning workflow's business states, if it declares any.
    states: Option<&'a super::states::StateMachine>,
}

/// What a reference is known to hold.
#[derive(Default)]
struct Found {
    sensitive: bool,
    /// `None`: not known before the run (node outputs are text).
    value_type: Option<VariableType>,
}

/// What a referenced node provides under an output key.
enum Provided {
    /// Cannot be told (the source itself has a problem, reported there).
    Unknown,
    No,
    Yes {
        sensitive: bool,
    },
}

impl WorkflowGraph {
    /// Every problem of the graph of workflow `owner` in `profile`, with the
    /// inputs and outputs `owner` declares there. The graph may run if no
    /// issue is an [`IssueSeverity::Error`].
    pub fn validate(
        &self,
        owner: WorkflowId,
        profile: &Profile,
        registry: &ActionRegistry,
    ) -> Vec<GraphIssue> {
        let (inputs, outputs, variables) = profile
            .workflow(owner)
            .map(|w| {
                (
                    w.inputs.as_slice(),
                    w.outputs.as_slice(),
                    w.variables.as_slice(),
                )
            })
            .unwrap_or_default();
        let states = profile.workflow(owner).and_then(|w| w.states.as_ref());
        self.check(
            owner,
            (inputs, outputs, variables, states),
            profile,
            registry,
            None,
        )
    }

    /// [`WorkflowGraph::validate`] that also checks `shared.` references
    /// against the shared variable definitions: unknown variables, types
    /// that cannot fill their parameter, and sensitive values flowing into
    /// values that are not marked sensitive.
    pub fn validate_with_variables(
        &self,
        owner: WorkflowId,
        profile: &Profile,
        registry: &ActionRegistry,
        shared: &[VariableDefinition],
    ) -> Vec<GraphIssue> {
        let (inputs, outputs, variables) = profile
            .workflow(owner)
            .map(|w| {
                (
                    w.inputs.as_slice(),
                    w.outputs.as_slice(),
                    w.variables.as_slice(),
                )
            })
            .unwrap_or_default();
        let states = profile.workflow(owner).and_then(|w| w.states.as_ref());
        self.check(
            owner,
            (inputs, outputs, variables, states),
            profile,
            registry,
            Some(shared),
        )
    }

    /// Every problem of this graph as the graph of `workflow`, which need
    /// not be saved: its own inputs and outputs are used.
    pub fn validate_as(
        &self,
        workflow: &Workflow,
        profile: &Profile,
        registry: &ActionRegistry,
    ) -> Vec<GraphIssue> {
        self.check(
            workflow.id,
            (
                &workflow.inputs,
                &workflow.outputs,
                &workflow.variables,
                workflow.states.as_ref(),
            ),
            profile,
            registry,
            None,
        )
    }

    fn check(
        &self,
        owner: WorkflowId,
        (inputs, outputs, variables, states): (
            &[WorkflowInput],
            &[WorkflowOutput],
            &[WorkflowVariable],
            Option<&super::states::StateMachine>,
        ),
        profile: &Profile,
        registry: &ActionRegistry,
        shared: Option<&[VariableDefinition]>,
    ) -> Vec<GraphIssue> {
        let mut checker = Checker {
            graph: self,
            profile,
            registry,
            issues: Vec::new(),
            ancestors: BTreeMap::new(),
            inputs,
            outputs,
            variables,
            shared,
            states,
        };
        checker.declarations();
        checker.variable_declarations();
        checker.state_declarations(owner);
        // Semantic checks need an acyclic graph whose connections all refer
        // to existing nodes; other structural problems do not hide them.
        if checker.structure() {
            checker.compute_ancestors();
            checker.nodes(owner);
            checker.parallel_writes();
        }
        checker.issues
    }

    /// Whether the graph may run.
    pub fn is_runnable(issues: &[GraphIssue]) -> bool {
        issues.iter().all(|i| i.severity != IssueSeverity::Error)
    }
}

impl<'a> Checker<'a> {
    /// Structural checks; `true` if semantic checks can run.
    fn structure(&mut self) -> bool {
        let graph = self.graph;
        if graph.version == 0 || graph.version > GRAPH_VERSION {
            self.issues.push(GraphIssue::coded(
                None,
                "graph-version-unsupported",
                format!("graph format {} is not supported", graph.version),
            ));
            return false;
        }
        if graph.version < graph.required_version() {
            self.issues.push(GraphIssue::coded(
                None,
                "graph-version-unsupported",
                format!(
                    "the workflow uses steps of graph format {}; it is stored as format {}",
                    graph.required_version(),
                    graph.version
                ),
            ));
        }
        let mut analysable = true;
        if graph.nodes.len() > MAX_NODES {
            self.issues.push(GraphIssue::error(
                None,
                format!("a workflow can have at most {MAX_NODES} nodes"),
            ));
        }
        let unique = self.identities();
        let mut edges = BTreeSet::new();
        let mut per_port: BTreeMap<(&NodeId, Port), usize> = BTreeMap::new();
        for edge in &graph.edges {
            let (Some(from), Some(to)) = (graph.node(&edge.from), graph.node(&edge.to)) else {
                analysable = false;
                self.issues.push(GraphIssue::error(
                    graph.node(&edge.from).map(|n| &n.id),
                    format!(
                        "a connection refers to a missing node ({} → {})",
                        edge.from, edge.to
                    ),
                ));
                continue;
            };
            if edge.from == edge.to {
                self.issues.push(GraphIssue::error(
                    Some(&from.id),
                    "a node cannot connect to itself",
                ));
            }
            if !from.kind.ports().contains(&edge.port) {
                self.issues.push(GraphIssue::error(
                    Some(&from.id),
                    format!("a {} node has no {:?} output", from.kind.name(), edge.port),
                ));
            }
            if matches!(to.kind, NodeKind::Trigger) {
                self.issues.push(GraphIssue::error(
                    Some(&to.id),
                    "nothing can connect into the start node",
                ));
            }
            if !edges.insert((&edge.from, edge.port, &edge.to)) {
                self.issues.push(GraphIssue::error(
                    Some(&from.id),
                    "the same connection exists twice",
                ));
            }
            *per_port.entry((&edge.from, edge.port)).or_default() += 1;
        }
        for ((id, port), count) in per_port {
            let parallel = matches!(graph.node(id).map(|n| &n.kind), Some(NodeKind::Parallel));
            if count > 1 && !parallel {
                self.issues.push(GraphIssue::error(
                    Some(id),
                    format!(
                        "the {port:?} output connects to {count} nodes; branch with a Parallel or Condition node"
                    ),
                ));
            }
        }
        self.degrees();
        if graph.topological_order().is_none() {
            analysable = false;
            self.issues.push(GraphIssue::error(
                None,
                "the workflow contains a cycle; use a Loop node to repeat steps",
            ));
        }
        analysable && unique
    }

    /// Unique node ids and exactly one start node; `true` if ids are unique.
    fn identities(&mut self) -> bool {
        let graph = self.graph;
        let mut seen = BTreeSet::new();
        for node in &graph.nodes {
            if !seen.insert(&node.id) {
                self.issues.push(GraphIssue::error(
                    Some(&node.id),
                    format!("the node id `{}` is used twice", node.id),
                ));
            }
        }
        let triggers: Vec<_> = graph
            .nodes
            .iter()
            .filter(|n| matches!(n.kind, NodeKind::Trigger))
            .collect();
        match triggers.as_slice() {
            [] => self
                .issues
                .push(GraphIssue::error(None, "the workflow needs a start node")),
            [_] => {}
            [_, extra @ ..] => {
                for node in extra {
                    self.issues.push(GraphIssue::error(
                        Some(&node.id),
                        "a workflow has exactly one start node",
                    ));
                }
            }
        }

        seen.len() == graph.nodes.len()
    }

    /// Incoming and outgoing connection counts per node kind.
    fn degrees(&mut self) {
        let graph = self.graph;
        for node in &graph.nodes {
            let incoming = graph.incoming(&node.id).count();
            match node.kind {
                NodeKind::Join if incoming < 2 => self.issues.push(GraphIssue::warning(
                    Some(&node.id),
                    "a Join node waits for two or more branches",
                )),
                NodeKind::Trigger | NodeKind::Join => {}
                _ if incoming == 0 => self.issues.push(GraphIssue::error(
                    Some(&node.id),
                    "this node is not connected to the workflow",
                )),
                _ if incoming > 1 => self.issues.push(GraphIssue::error(
                    Some(&node.id),
                    "only a Join node can have several incoming connections",
                )),
                _ => {}
            }
            if matches!(node.kind, NodeKind::Parallel) && graph.outgoing(&node.id).count() < 2 {
                self.issues.push(GraphIssue::warning(
                    Some(&node.id),
                    "a Parallel node needs at least two branches",
                ));
            }
        }
    }

    fn compute_ancestors(&mut self) {
        let graph = self.graph;
        let Some(order) = graph.topological_order() else {
            return;
        };
        for id in order {
            let mut set = BTreeSet::new();
            for edge in graph.incoming(id) {
                set.insert(&edge.from);
                if let Some(parent) = self.ancestors.get(&edge.from) {
                    set.extend(parent.iter().copied());
                }
            }
            self.ancestors.insert(id, set);
        }
    }

    fn is_ancestor(&self, ancestor: &NodeId, of: &NodeId) -> bool {
        self.ancestors
            .get(of)
            .is_some_and(|set| set.contains(ancestor))
    }

    /// Checks that `reference` can be resolved at `node`; `true` if the
    /// value it refers to is sensitive.
    fn check_reference(&mut self, node: &NodeId, reference: &Reference) -> bool {
        if self.is_variable(reference) {
            // A variable: readable anywhere, with the value on the path.
            if let Some(variable) = self.variables.iter().find(|v| v.key == reference.output) {
                return variable.sensitive;
            }
            self.issues.push(GraphIssue::error(
                Some(node),
                format!(
                    "{reference}: this workflow has no variable `{}`",
                    reference.output
                ),
            ));
            return false;
        }
        if !self.is_ancestor(&reference.node, node) {
            self.issues.push(GraphIssue::error(
                Some(node),
                format!(
                    "{reference}: `{}` does not run before this node",
                    reference.node
                ),
            ));
            return false;
        }
        match self.provided(reference) {
            Provided::Yes { sensitive } => sensitive,
            Provided::Unknown => false,
            Provided::No => {
                self.issues.push(GraphIssue::error(
                    Some(node),
                    format!(
                        "{reference}: `{}` provides no output `{}`",
                        reference.node, reference.output
                    ),
                ));
                false
            }
        }
    }

    /// What the node `reference` points to provides under its key: an
    /// action its declared outputs, the start node the workflow's inputs,
    /// a sub-workflow the called workflow's outputs.
    fn provided(&self, reference: &Reference) -> Provided {
        let Some(source) = self.graph.node(&reference.node) else {
            return Provided::No;
        };
        let key = reference.output.as_str();
        let found = |sensitive: Option<bool>| match sensitive {
            Some(sensitive) => Provided::Yes { sensitive },
            None => Provided::No,
        };
        match &source.kind {
            NodeKind::Action { action, .. } => {
                let Some(definition) = self
                    .profile
                    .action(*action)
                    .and_then(|instance| self.registry.definition(&instance.action_type))
                else {
                    return Provided::Unknown;
                };
                found(
                    definition
                        .node
                        .outputs
                        .iter()
                        .find(|o| o.key == key)
                        .map(|o| o.sensitive),
                )
            }
            NodeKind::Trigger => found(
                self.inputs
                    .iter()
                    .find(|i| i.key == key)
                    .map(|i| i.sensitive),
            ),
            NodeKind::Call { workflow, .. } => match self.profile.workflow(*workflow) {
                Some(callee) => found(
                    callee
                        .outputs
                        .iter()
                        .find(|o| o.key == key)
                        .map(|o| o.sensitive),
                ),
                None => Provided::Unknown,
            },
            NodeKind::Question(super::interactive::Question {
                answer:
                    super::AnswerSpec::Choice {
                        from_projects: true,
                        multiple: true,
                        ..
                    },
                ..
            }) if !matches!(key, "answer" | "count") => {
                // Per-project outputs depend on the profile when asked.
                Provided::Unknown
            }
            // Checklist items read from data have keys known only then.
            NodeKind::Checklist(checklist)
                if checklist.items_from.is_some() && !matches!(key, "checked" | "total") =>
            {
                Provided::Unknown
            }
            NodeKind::Question(_)
            | NodeKind::Checklist(_)
            | NodeKind::DynamicChoice(_)
            | NodeKind::Command(_)
            | NodeKind::Terminal(_)
            | NodeKind::BuildUrl(_)
            | NodeKind::WaitEvent { .. }
            | NodeKind::Transition { .. } => found(
                super::interactive_outputs(&source.kind)
                    .iter()
                    .find(|o| o.key == key)
                    .map(|o| o.sensitive),
            ),
            _ => Provided::No,
        }
    }

    /// Checks the references of a mapping at `node`; `true` if the value
    /// can contain a sensitive one. A template renders every reference as
    /// text, so values that never become text (credential names,
    /// resources) cannot be part of one.
    fn check_mapping(&mut self, node: &NodeId, mapping: &Mapping) -> bool {
        let references = match mapping.references() {
            Ok(references) => references,
            Err(error) => {
                self.issues
                    .push(GraphIssue::error(Some(node), error.to_string()));
                return false;
            }
        };
        let mut sensitive = false;
        for reference in &references {
            let found = self.check_variable(node, reference);
            sensitive |= found.sensitive;
            if matches!(mapping, Mapping::Template { .. })
                && let Some(value_type) = found.value_type
                && !renders_as_text(value_type)
            {
                self.issues.push(GraphIssue::error(
                    Some(node),
                    format!(
                        "{{{{ {reference} }}}} is a {} value and cannot be part of text",
                        value_type.name()
                    ),
                ));
            }
        }
        sensitive
    }

    /// Checks one reference of any root at `node`.
    fn check_variable(&mut self, node: &NodeId, reference: &VariableRef) -> Found {
        match reference {
            VariableRef::Step(step) => Found {
                sensitive: self.check_reference(node, step),
                value_type: None,
            },
            VariableRef::System(variable) => Found {
                sensitive: false,
                value_type: Some(variable.value_type()),
            },
            // Declared by a module: checked when it is resolved, against
            // the module registry of the agent that runs it.
            VariableRef::Module(_) => Found::default(),
            // Without the definitions the variable is checked when it is
            // resolved at run time.
            VariableRef::Shared(key) => match self.shared {
                None => Found::default(),
                Some(definitions) => {
                    if let Some(definition) = definitions.iter().find(|d| &d.key == key) {
                        Found {
                            sensitive: definition.sensitive,
                            value_type: Some(definition.value_type),
                        }
                    } else {
                        self.issues.push(GraphIssue::error(
                            Some(node),
                            format!("{{{{ {reference} }}}}: there is no shared variable `{key}`"),
                        ));
                        Found::default()
                    }
                }
            },
        }
    }

    /// Checks a mapping that fills parameter `key` of `kind`; `true` if the
    /// value can contain a sensitive one.
    ///
    /// A whole-value reference whose type is known (system variables,
    /// shared variables with known definitions) must fit the parameter, and
    /// so must its default. Node outputs are text converted at run time;
    /// a declared output kind that can never fit is a warning, so graphs
    /// that were accepted before keep running.
    fn check_typed_mapping(
        &mut self,
        node: &NodeId,
        key: &str,
        mapping: &Mapping,
        kind: &ParameterKind,
    ) -> bool {
        let sensitive = self.check_mapping(node, mapping);
        let step = match mapping {
            Mapping::Output { reference, .. }
            | Mapping::Variable {
                reference: VariableRef::Step(reference),
                ..
            } => Some(reference),
            Mapping::Variable { reference, default } => {
                let found = self.peek_type(reference);
                if let Some(value_type) = found
                    && !value_type.assignable_to(kind)
                {
                    self.issues.push(GraphIssue::error(
                        Some(node),
                        format!(
                            "parameter `{key}`: {{{{ {reference} }}}} is a {} value, the parameter expects {}",
                            value_type.name(),
                            expects(kind)
                        ),
                    ));
                }
                if let Some(default) = default
                    && default.to_parameter(kind).is_none()
                {
                    self.issues.push(GraphIssue::error(
                        Some(node),
                        format!(
                            "parameter `{key}`: the default is a {} value, the parameter expects {}",
                            default.value_type().name(),
                            expects(kind)
                        ),
                    ));
                }
                None
            }
            Mapping::Template { .. } => None,
        };
        if matches!(kind, ParameterKind::Script) {
            self.issues.push(GraphIssue::error(
                Some(node),
                format!(
                    "parameter `{key}` names a script: only a script chosen here can fill it, never a node output or template"
                ),
            ));
            return sensitive;
        }
        if let Some(reference) = step {
            if matches!(kind, ParameterKind::Resource { .. }) {
                self.issues.push(GraphIssue::warning(
                    Some(node),
                    format!(
                        "parameter `{key}` is a resource; a node output cannot fill it, so the node fails when it runs"
                    ),
                ));
            } else if let Some(output) = self.output_kind(reference)
                && !output_fits(output, kind)
            {
                self.issues.push(GraphIssue::warning(
                    Some(node),
                    format!(
                        "parameter `{key}`: {reference} is {}, the parameter expects {}",
                        output_name(output),
                        expects(kind)
                    ),
                ));
            }
        }
        sensitive
    }

    /// The known type of a non-`steps` reference, without reporting
    /// anything (`check_mapping` did).
    fn peek_type(&self, reference: &VariableRef) -> Option<VariableType> {
        match reference {
            VariableRef::Step(_) | VariableRef::Module(_) => None,
            VariableRef::System(variable) => Some(variable.value_type()),
            VariableRef::Shared(key) => self
                .shared?
                .iter()
                .find(|d| &d.key == key)
                .map(|d| d.value_type),
        }
    }

    /// The declared kind of the output `reference` points to, if known.
    fn output_kind(&self, reference: &Reference) -> Option<ValueKind> {
        if self.is_variable(reference) {
            return self
                .variables
                .iter()
                .find(|v| v.key == reference.output)
                .map(|v| v.kind);
        }
        let source = self.graph.node(&reference.node)?;
        let key = reference.output.as_str();
        match &source.kind {
            NodeKind::Action { action, .. } => {
                let instance = self.profile.action(*action)?;
                self.declared_output(&instance.action_type, key)
            }
            NodeKind::Trigger => self.inputs.iter().find(|i| i.key == key).map(|i| i.kind),
            NodeKind::Call { workflow, .. } => self
                .profile
                .workflow(*workflow)?
                .outputs
                .iter()
                .find(|o| o.key == key)
                .map(|o| o.kind),
            NodeKind::Question(_)
            | NodeKind::Checklist(_)
            | NodeKind::DynamicChoice(_)
            | NodeKind::Command(_)
            | NodeKind::Terminal(_)
            | NodeKind::BuildUrl(_)
            | NodeKind::WaitEvent { .. }
            | NodeKind::Transition { .. } => super::interactive_outputs(&source.kind)
                .into_iter()
                .find(|o| o.key == key)
                .map(|o| o.kind),
            _ => None,
        }
    }

    fn declared_output(&self, action_type: &crate::ActionTypeId, key: &str) -> Option<ValueKind> {
        self.registry
            .definition(action_type)?
            .node
            .outputs
            .iter()
            .find(|o| o.key == key)
            .map(|o| o.kind)
    }

    /// Whether `reference` reads a variable (`steps.vars.output.<key>` in a
    /// workflow that declares variables).
    fn is_variable(&self, reference: &Reference) -> bool {
        !self.variables.is_empty() && reference.node.as_str() == VARIABLES_NODE
    }

    /// The declared variables: valid, unique keys, initial values of their
    /// kind, and the `vars` node id reserved.
    fn variable_declarations(&mut self) {
        if self.variables.is_empty() {
            return;
        }
        if self.variables.len() > MAX_WORKFLOW_VALUES {
            self.issues.push(GraphIssue::error(
                None,
                format!("a workflow can have at most {MAX_WORKFLOW_VALUES} variables"),
            ));
        }
        let mut seen = BTreeSet::new();
        for variable in self.variables {
            let key = &variable.key;
            if !is_value_key(key) {
                self.issues.push(GraphIssue::error(
                    None,
                    format!(
                        "`{key}` is not a valid variable key: use 1–64 letters, digits and `_`"
                    ),
                ));
            } else if !seen.insert(key) {
                self.issues.push(GraphIssue::error(
                    None,
                    format!("the variable `{key}` is declared twice"),
                ));
            }
            if let Some(initial) = &variable.initial
                && let Err(error) = convert(variable.kind, initial, self.profile)
            {
                self.issues.push(GraphIssue::error(
                    None,
                    format!("the initial value of the variable `{key}` {error}"),
                ));
            }
            let set = self.graph.nodes.iter().any(
                |n| matches!(&n.kind, NodeKind::SetVariable { values } if values.contains_key(key)),
            );
            if !set && variable.initial.is_none() {
                self.issues.push(GraphIssue::warning(
                    None,
                    format!("the variable `{key}` has no initial value and no node sets it"),
                ));
            }
        }
        for node in &self.graph.nodes {
            if node.id.as_str() == VARIABLES_NODE {
                self.issues.push(GraphIssue::error(
                    Some(&node.id),
                    format!(
                        "the node id `{VARIABLES_NODE}` is reserved for variables; rename this node"
                    ),
                ));
            }
        }
    }

    /// A Set variable node sets declared variables; sensitive values only
    /// sensitive ones.
    fn set_variable_node(&mut self, id: &NodeId, values: &BTreeMap<String, Mapping>) {
        if values.is_empty() {
            self.issues
                .push(GraphIssue::warning(Some(id), "this node sets no variables"));
        }
        for (key, mapping) in values {
            let sensitive = self.check_mapping(id, mapping);
            match self.variables.iter().find(|v| &v.key == key) {
                None => self.issues.push(GraphIssue::error(
                    Some(id),
                    format!("`{key}` is not a variable of this workflow; declare it first"),
                )),
                Some(variable) if sensitive && !variable.sensitive => {
                    self.issues.push(GraphIssue::error(
                        Some(id),
                        format!(
                            "`{key}` gets a sensitive value; mark the variable sensitive so it stays out of history"
                        ),
                    ));
                }
                Some(_) => {}
            }
        }
    }

    /// Set variable nodes in different branches of a Parallel node that set
    /// the same variable: the Join after them fails at run time unless they
    /// set the same value.
    fn parallel_writes(&mut self) {
        let graph = self.graph;
        let writers: Vec<(&NodeId, &String)> = graph
            .nodes
            .iter()
            .filter_map(|n| match &n.kind {
                NodeKind::SetVariable { values } => Some(values.keys().map(move |k| (&n.id, k))),
                _ => None,
            })
            .flatten()
            .collect();
        let in_branch =
            |start: &NodeId, node: &NodeId| start == node || self.is_ancestor(start, node);
        let mut warned = BTreeSet::new();
        let mut issues = Vec::new();
        for parallel in graph
            .nodes
            .iter()
            .filter(|n| matches!(n.kind, NodeKind::Parallel))
        {
            let branches: Vec<&NodeId> = graph.outgoing(&parallel.id).map(|e| &e.to).collect();
            for (i, (a, key)) in writers.iter().enumerate() {
                for (b, other) in writers.iter().skip(i + 1) {
                    if key != other || a == b || self.is_ancestor(a, b) || self.is_ancestor(b, a) {
                        continue;
                    }
                    let apart = branches.iter().any(|x| {
                        in_branch(x, a) && branches.iter().any(|y| y != x && in_branch(y, b))
                    });
                    if apart && warned.insert(((*a).clone(), (*b).clone(), (*key).clone())) {
                        issues.push(GraphIssue::warning(
                            Some(b),
                            format!(
                                "`{a}` sets the variable `{key}` in a parallel branch too; the Join fails if they set different values"
                            ),
                        ));
                    }
                }
            }
        }
        self.issues.extend(issues);
    }

    /// The workflow's declared inputs and outputs: valid, unique keys,
    /// defaults of the declared kind, and outputs some Output node sets.
    fn declarations(&mut self) {
        let mut issues = Vec::new();
        for (what, keys) in [
            (
                "input",
                self.inputs
                    .iter()
                    .map(|i| i.key.as_str())
                    .collect::<Vec<_>>(),
            ),
            (
                "output",
                self.outputs.iter().map(|o| o.key.as_str()).collect(),
            ),
        ] {
            if keys.len() > MAX_WORKFLOW_VALUES {
                issues.push(GraphIssue::error(
                    None,
                    format!("a workflow can have at most {MAX_WORKFLOW_VALUES} {what}s"),
                ));
            }
            let mut seen = BTreeSet::new();
            for key in keys {
                if !is_value_key(key) {
                    issues.push(GraphIssue::error(
                        None,
                        format!(
                            "`{key}` is not a valid {what} key: use 1–64 letters, digits and `_`"
                        ),
                    ));
                } else if !seen.insert(key) {
                    issues.push(GraphIssue::error(
                        None,
                        format!("the {what} `{key}` is declared twice"),
                    ));
                }
            }
        }
        for input in self.inputs {
            if let Some(default) = &input.default {
                if let Err(error) = convert(input.kind, default, self.profile) {
                    issues.push(GraphIssue::error(
                        None,
                        format!("the default of the input `{}` {error}", input.key),
                    ));
                }
                if input.required {
                    issues.push(GraphIssue::warning(
                        None,
                        format!(
                            "the input `{}` is required, so its default is never used",
                            input.key
                        ),
                    ));
                }
            }
        }
        for output in self.outputs {
            let set = self.graph.nodes.iter().any(|n| {
                matches!(&n.kind, NodeKind::Output { values } if values.contains_key(&output.key))
            });
            if !set {
                issues.push(GraphIssue::warning(
                    None,
                    format!(
                        "no Output node sets the output `{}`; callers will not get it",
                        output.key
                    ),
                ));
            }
        }
        self.issues.extend(issues);
    }

    /// A sub-workflow: the called workflow exists, does not lead back here,
    /// is not nested too deeply, and gets a value for every required input
    /// and only for declared ones; sensitive values go to sensitive inputs.
    fn call_node(
        &mut self,
        id: &NodeId,
        owner: WorkflowId,
        workflow: WorkflowId,
        mappings: &BTreeMap<String, Mapping>,
        policy: ErrorPolicy,
    ) {
        self.nested(id, owner, workflow);
        if policy.retry.attempts > 0 {
            self.issues.push(GraphIssue::error(
                Some(id),
                "a sub-workflow cannot be retried",
            ));
        }
        if policy
            .timeout_ms
            .is_some_and(|ms| ms == 0 || ms > MAX_TIMEOUT_MS)
        {
            self.issues.push(GraphIssue::error(
                Some(id),
                "the timeout must be between 1 ms and 10 minutes",
            ));
        }
        let Some(callee) = self.profile.workflow(workflow) else {
            return;
        };
        for (key, mapping) in mappings {
            let sensitive = self.check_mapping(id, mapping);
            match callee.inputs.iter().find(|input| &input.key == key) {
                None => self.issues.push(GraphIssue::error(
                    Some(id),
                    format!("`{key}` is not an input of {}", callee.name),
                )),
                Some(input) if sensitive && !input.sensitive => {
                    self.issues.push(GraphIssue::error(
                        Some(id),
                        format!(
                            "`{key}` gets a sensitive value, but {} does not mark that input sensitive",
                            callee.name
                        ),
                    ));
                }
                Some(_) => {}
            }
        }
        for input in &callee.inputs {
            if input.required && !mappings.contains_key(&input.key) {
                self.issues.push(GraphIssue::error(
                    Some(id),
                    format!(
                        "{} needs a value for its input `{}`",
                        callee.name, input.key
                    ),
                ));
            }
        }
    }

    /// An Output node sets declared outputs; sensitive values only
    /// sensitive ones.
    fn output_node(&mut self, id: &NodeId, values: &BTreeMap<String, Mapping>) {
        if values.is_empty() {
            self.issues
                .push(GraphIssue::warning(Some(id), "this node sets no outputs"));
        }
        for (key, mapping) in values {
            let sensitive = self.check_mapping(id, mapping);
            match self.outputs.iter().find(|o| &o.key == key) {
                None => self.issues.push(GraphIssue::error(
                    Some(id),
                    format!("`{key}` is not an output of this workflow; declare it first"),
                )),
                Some(output) if sensitive && !output.sensitive => {
                    self.issues.push(GraphIssue::error(
                        Some(id),
                        format!(
                            "`{key}` gets a sensitive value; mark the output sensitive so it stays out of history"
                        ),
                    ));
                }
                Some(_) => {}
            }
        }
    }

    /// Recursion and depth of a nested workflow (Loop, Call).
    fn nested(&mut self, id: &NodeId, owner: WorkflowId, workflow: WorkflowId) {
        if let Some(callee) = self.profile.workflow(workflow)
            && callee
                .graph
                .as_ref()
                .is_some_and(WorkflowGraph::is_interactive)
        {
            self.issues.push(GraphIssue::error(
                Some(id),
                format!(
                    "{} asks questions or waits; it cannot run inside another workflow",
                    callee.name
                ),
            ));
        }
        match nesting(self.profile, workflow, &mut vec![owner]) {
            Err(message) => self.issues.push(GraphIssue::error(Some(id), message)),
            Ok(depth) if depth >= MAX_NESTING => self.issues.push(GraphIssue::error(
                Some(id),
                format!("workflows can be nested at most {MAX_NESTING} levels deep"),
            )),
            Ok(_) => {}
        }
    }

    fn nodes(&mut self, owner: WorkflowId) {
        let graph = self.graph;
        for node in &graph.nodes {
            let id = &node.id;
            match &node.kind {
                NodeKind::Trigger | NodeKind::Parallel | NodeKind::Join => {}
                NodeKind::Stop { message, .. } => {
                    if message.chars().count() > super::interactive::MAX_PROMPT {
                        self.issues.push(GraphIssue::error(
                            Some(id),
                            "the end message is longer than 500 characters",
                        ));
                    }
                }
                NodeKind::Action {
                    action,
                    overrides,
                    mappings,
                    policy,
                    confirm,
                } => {
                    self.action_node(id, *action, overrides, mappings, *policy);
                    if let Some(confirm) = confirm {
                        self.prompt_text(id, "the confirmation", &confirm.prompt, true);
                    }
                }
                NodeKind::Condition { predicate } => self.predicate(id, predicate),
                NodeKind::DynamicChoice(choice) => self.dynamic_choice(id, choice),
                NodeKind::Command(command) => self.command_node(id, command),
                NodeKind::Terminal(command) => {
                    self.command_node(id, command);
                    if command.timeout_seconds.is_some() || command.max_output_kib.is_some() {
                        self.issues.push(GraphIssue::error(
                            Some(id),
                            "a terminal session has no timeout or output limit: the user ends it",
                        ));
                    }
                }
                NodeKind::BuildUrl(build) => self.build_url(id, build),
                NodeKind::WaitEvent {
                    source,
                    timeout_minutes,
                    ..
                } => self.wait_event(id, source, *timeout_minutes),
                NodeKind::Transition { to } => self.transition(id, to),
                NodeKind::Loop { workflow, times } => {
                    if *times == 0 || *times > MAX_LOOP_ITERATIONS {
                        self.issues.push(GraphIssue::error(
                            Some(id),
                            format!("a loop runs between 1 and {MAX_LOOP_ITERATIONS} times"),
                        ));
                    }
                    self.nested(id, owner, *workflow);
                    if let Some(callee) = self.profile.workflow(*workflow)
                        && callee.inputs.iter().any(|input| input.required)
                    {
                        self.issues.push(GraphIssue::error(
                            Some(id),
                            format!(
                                "{} needs input values; run it with a Sub-workflow node",
                                callee.name
                            ),
                        ));
                    }
                }
                NodeKind::Call {
                    workflow,
                    inputs,
                    policy,
                } => {
                    if policy.on_error == super::OnError::Ask {
                        self.issues.push(GraphIssue::error(
                            Some(id),
                            "a sub-workflow cannot ask after a failure; connect its error output",
                        ));
                    }
                    self.call_node(id, owner, *workflow, inputs, *policy);
                }
                NodeKind::Output { values } => self.output_node(id, values),
                NodeKind::SetVariable { values } => self.set_variable_node(id, values),
                NodeKind::Question(_) | NodeKind::Checklist(_) | NodeKind::Wait { .. } => {
                    self.interactive_node(node);
                }
                NodeKind::Delay { ms } => {
                    if *ms > MAX_DELAY_MS {
                        self.issues
                            .push(GraphIssue::error(Some(id), "a delay is at most 10 minutes"));
                    }
                }
            }
            if !matches!(node.kind, NodeKind::Trigger)
                && graph
                    .trigger()
                    .is_some_and(|t| !self.is_ancestor(&t.id, id))
            {
                self.issues.push(GraphIssue::error(
                    Some(id),
                    "this node cannot be reached from the start node",
                ));
            }
        }
    }

    /// A Question, Checklist or Wait: texts and their placeholders, option
    /// and item keys, answer limits, and answers that lead nowhere.
    #[allow(clippy::too_many_lines)]
    fn interactive_node(&mut self, node: &super::Node) {
        use super::interactive::{
            AnswerSpec, Completion, MAX_CHECKLIST_ITEMS, MAX_OPTIONS, MAX_PROMPT, MAX_TEXT_ANSWER,
            MAX_WAIT_MINUTES, RESERVED_OUTPUTS,
        };
        let id = &node.id;
        let text = |checker: &mut Self, what: &str, value: &str, required: bool| {
            if required && value.trim().is_empty() {
                checker
                    .issues
                    .push(GraphIssue::error(Some(id), format!("{what} is empty")));
            }
            if value.chars().count() > MAX_PROMPT {
                checker.issues.push(GraphIssue::error(
                    Some(id),
                    format!("{what} is longer than {MAX_PROMPT} characters"),
                ));
            }
            if value.contains("{{") {
                let mapping = Mapping::Template {
                    template: value.to_owned(),
                };
                if checker.check_mapping(id, &mapping) {
                    checker.issues.push(GraphIssue::error(
                        Some(id),
                        format!("{what} shows a sensitive value; questions and checklists cannot"),
                    ));
                }
            }
        };
        let keys = |checker: &mut Self, what: &str, list: Vec<&str>| {
            let mut seen = BTreeSet::new();
            for key in list {
                if !is_value_key(key) {
                    checker.issues.push(GraphIssue::error(
                        Some(id),
                        format!("the {what} key `{key}` is not valid: use letters, digits and `_`"),
                    ));
                } else if RESERVED_OUTPUTS.contains(&key) || key == "checked" {
                    checker.issues.push(GraphIssue::error(
                        Some(id),
                        format!("`{key}` is used by the node itself; choose another {what} key"),
                    ));
                }
                if !seen.insert(key) {
                    checker.issues.push(GraphIssue::error(
                        Some(id),
                        format!("the {what} key `{key}` is used twice"),
                    ));
                }
            }
        };
        let connected: BTreeSet<Port> = self.graph.outgoing(id).map(|e| e.port).collect();
        match &node.kind {
            NodeKind::Question(question) => {
                text(self, "the question", &question.prompt, true);
                text(self, "the description", &question.description, false);
                if let Some(predicate) = &question.visible_when {
                    self.predicate(id, predicate);
                }
                if let Some(default) = &question.default
                    && self.check_mapping(id, default)
                {
                    self.issues.push(GraphIssue::error(
                        Some(id),
                        "the default shows a sensitive value; questions cannot",
                    ));
                }
                if super::interactive::question_may_skip(question)
                    && super::interactive::skip_port(question, &connected).is_none()
                {
                    self.issues.push(GraphIssue::coded_warning(
                        Some(id),
                        "branch-unconnected",
                        "when the question is skipped this branch ends; connect `skipped`",
                    ));
                }
                match &question.answer {
                    AnswerSpec::YesNo => {
                        if connected.is_empty() {
                            self.issues.push(GraphIssue::warning(
                                Some(id),
                                "neither answer leads anywhere; connect Yes or No",
                            ));
                        }
                    }
                    AnswerSpec::Confirm => {}
                    AnswerSpec::Choice {
                        options,
                        from_projects,
                        multiple,
                        min,
                        max,
                        branch,
                    } => {
                        if *from_projects {
                            if *branch {
                                self.issues.push(GraphIssue::error(
                                    Some(id),
                                    "a question about projects cannot branch per option; use Condition nodes",
                                ));
                            }
                            if self.profile.projects.is_empty() && options.is_empty() {
                                self.issues.push(GraphIssue::warning(
                                    Some(id),
                                    "this profile has no projects to choose from",
                                ));
                            }
                        }
                        if (!*from_projects && options.is_empty()) || options.len() > MAX_OPTIONS {
                            self.issues.push(GraphIssue::error(
                                Some(id),
                                format!("a choice has 1 to {MAX_OPTIONS} options"),
                            ));
                        }
                        keys(
                            self,
                            "option",
                            options.iter().map(|o| o.key.as_str()).collect(),
                        );
                        for option in options {
                            text(self, "an option's label", &option.label, true);
                        }
                        if *multiple && *branch {
                            self.issues.push(GraphIssue::error(
                                Some(id),
                                "a question with several answers cannot branch per option",
                            ));
                        }
                        if !*multiple && (min.is_some() || max.is_some()) {
                            self.issues.push(GraphIssue::error(
                                Some(id),
                                "limits apply to questions with several answers",
                            ));
                        }
                        if let (Some(min), Some(max)) = (min, max)
                            && min > max
                        {
                            self.issues.push(GraphIssue::error(
                                Some(id),
                                "the least number of choices is above the most",
                            ));
                        }
                        let available = u32::try_from(options.len()).unwrap_or(u32::MAX);
                        if !*from_projects && min.is_some_and(|min| min > available) {
                            self.issues.push(GraphIssue::error(
                                Some(id),
                                "more choices are required than there are options",
                            ));
                        }
                        if *branch && !*multiple && !*from_projects && !connected.is_empty() {
                            let open: Vec<&str> = options
                                .iter()
                                .enumerate()
                                .filter(|(index, _)| {
                                    u8::try_from(*index)
                                        .is_ok_and(|i| !connected.contains(&Port::Option(i)))
                                })
                                .map(|(_, o)| o.label.as_str())
                                .collect();
                            if !open.is_empty() {
                                self.issues.push(GraphIssue::warning(
                                    Some(id),
                                    format!(
                                        "choosing {} ends this branch; connect it if it should go on",
                                        open.join(", ")
                                    ),
                                ));
                            }
                        }
                    }
                    AnswerSpec::DateTime { mode, min, max } => {
                        for (what, bound) in [("earliest", min), ("latest", max)] {
                            if let Some(bound) = bound
                                && !mode.parses(bound)
                            {
                                self.issues.push(GraphIssue::error(
                                    Some(id),
                                    format!("the {what} value is not of the answer's form"),
                                ));
                            }
                        }
                        if let (Some(min), Some(max)) = (min, max)
                            && min > max
                        {
                            self.issues.push(GraphIssue::error(
                                Some(id),
                                "the earliest value is after the latest",
                            ));
                        }
                    }
                    AnswerSpec::Text {
                        min_length,
                        max_length,
                        pattern,
                        ..
                    } => {
                        if let Some(pattern) = pattern
                            && super::interactive::compile_pattern(pattern).is_none()
                        {
                            self.issues.push(GraphIssue::error(
                                Some(id),
                                "the required form is not a valid pattern (at most 256 characters)",
                            ));
                        }
                        let max = max_length.unwrap_or(u32::try_from(MAX_TEXT_ANSWER).unwrap_or(0));
                        if usize::try_from(max).unwrap_or(usize::MAX) > MAX_TEXT_ANSWER || max == 0
                        {
                            self.issues.push(GraphIssue::error(
                                Some(id),
                                format!(
                                    "a text answer has 1 to {MAX_TEXT_ANSWER} characters at most"
                                ),
                            ));
                        }
                        if *min_length > max {
                            self.issues.push(GraphIssue::error(
                                Some(id),
                                "the shortest answer is longer than the longest",
                            ));
                        }
                    }
                    AnswerSpec::Number { min, max, step } => {
                        if step.is_some_and(|step| step <= 0) {
                            self.issues.push(GraphIssue::error(
                                Some(id),
                                "the step of a number is a positive whole number",
                            ));
                        }
                        if let (Some(min), Some(max)) = (min, max)
                            && min > max
                        {
                            self.issues.push(GraphIssue::error(
                                Some(id),
                                "the smallest number is above the largest",
                            ));
                        }
                    }
                }
            }
            NodeKind::Checklist(checklist) => {
                text(self, "the title", &checklist.title, false);
                if (checklist.items.is_empty() && checklist.items_from.is_none())
                    || checklist.items.len() > MAX_CHECKLIST_ITEMS
                {
                    self.issues.push(GraphIssue::error(
                        Some(id),
                        format!("a checklist has 1 to {MAX_CHECKLIST_ITEMS} items"),
                    ));
                }
                keys(
                    self,
                    "item",
                    checklist.items.iter().map(|i| i.key.as_str()).collect(),
                );
                for item in &checklist.items {
                    text(self, "an item's label", &item.label, true);
                    if let Some(predicate) = &item.condition {
                        self.predicate(id, predicate);
                    }
                }
                if let Some(source) = &checklist.items_from
                    && self.dynamic_source(id, source)
                {
                    self.issues.push(GraphIssue::coded(
                        Some(id),
                        "choice-sensitive-source",
                        "checklist items cannot come from a value kept out of history",
                    ));
                }
                if checklist
                    .deadline_minutes
                    .is_some_and(|m| m == 0 || m > MAX_WAIT_MINUTES)
                {
                    self.issues.push(GraphIssue::error(
                        Some(id),
                        "a checklist's deadline is 1 minute to 7 days",
                    ));
                }
                match checklist.completion {
                    Completion::AtLeast { count } => {
                        let total = u32::try_from(checklist.items.len()).unwrap_or(u32::MAX);
                        if count == 0 || count > total {
                            self.issues.push(GraphIssue::error(
                                Some(id),
                                "the checklist needs between 1 and all of its items ticked",
                            ));
                        }
                    }
                    Completion::AllRequired
                        if checklist.auto_continue
                            && !checklist.items.is_empty()
                            && checklist.items.iter().all(|i| i.optional) =>
                    {
                        self.issues.push(GraphIssue::warning(
                            Some(id),
                            "every item is optional, so the checklist continues at once",
                        ));
                    }
                    _ => {}
                }
            }
            NodeKind::Wait {
                minutes: Some(minutes),
            } if *minutes == 0 || *minutes > MAX_WAIT_MINUTES => {
                self.issues.push(GraphIssue::error(
                    Some(id),
                    "a wait lasts from 1 minute to 7 days",
                ));
            }
            _ => {}
        }
    }

    /// A condition's predicate (Condition nodes, conditional checklist
    /// items).
    fn predicate(&mut self, id: &NodeId, predicate: &Predicate) {
        match predicate {
            Predicate::Equals { reference, .. } | Predicate::NotEmpty { reference } => {
                let reference = reference.clone();
                self.check_reference(id, &reference);
            }
            Predicate::Succeeded { node } => {
                if !self.is_ancestor(node, id) {
                    self.issues.push(GraphIssue::error(
                        Some(id),
                        format!("`{node}` does not run before this node"),
                    ));
                }
            }
            Predicate::ActiveProject { key } => {
                if !self.profile.projects.iter().any(|p| p.key.as_str() == key) {
                    self.issues.push(GraphIssue::error(
                        Some(id),
                        format!("this profile has no project `{key}`"),
                    ));
                }
            }
            Predicate::Compare { left, op, right } => {
                for operand in [left, right] {
                    self.operand(id, operand);
                }
                if op.is_numeric() {
                    for operand in [left, right] {
                        if let super::Operand::Value { value } = operand
                            && value.trim().parse::<f64>().is_err()
                        {
                            self.issues.push(GraphIssue::coded(
                                Some(id),
                                "condition-invalid",
                                format!("`{value}` is not a number, which this comparison needs"),
                            ));
                        }
                    }
                }
            }
            Predicate::IsEmpty { operand } => self.operand(id, operand),
            Predicate::All { of } | Predicate::Any { of } => {
                if of.is_empty() {
                    self.issues.push(GraphIssue::coded(
                        Some(id),
                        "condition-invalid",
                        "a combined condition needs at least one part",
                    ));
                }
                if self.predicate_depth_checked(id, predicate) {
                    for part in of {
                        self.predicate_part(id, part);
                    }
                }
            }
            Predicate::Not { of } => {
                if self.predicate_depth_checked(id, predicate) {
                    self.predicate_part(id, of);
                }
            }
        }
    }

    /// A part of a combined condition (its size is checked once, at the
    /// top).
    fn predicate_part(&mut self, id: &NodeId, predicate: &Predicate) {
        match predicate {
            Predicate::All { of } | Predicate::Any { of } => {
                for part in of {
                    self.predicate_part(id, part);
                }
            }
            Predicate::Not { of } => self.predicate_part(id, of),
            other => self.predicate(id, other),
        }
    }

    /// Whether a combined condition is within the size limits; reports it
    /// when not.
    fn predicate_depth_checked(&mut self, id: &NodeId, predicate: &Predicate) -> bool {
        let (depth, leaves) = predicate.shape();
        if depth > super::MAX_PREDICATE_DEPTH || leaves > super::MAX_PREDICATE_LEAVES {
            self.issues.push(GraphIssue::coded(
                Some(id),
                "condition-invalid",
                format!(
                    "a condition nests at most {} levels and has at most {} parts",
                    super::MAX_PREDICATE_DEPTH,
                    super::MAX_PREDICATE_LEAVES
                ),
            ));
            return false;
        }
        true
    }

    /// A side of a comparison: a reference it can read here. A sensitive
    /// value may be compared (the condition shows only true or false).
    fn operand(&mut self, id: &NodeId, operand: &super::Operand) {
        if let super::Operand::Reference { reference } = operand {
            let found = self.check_variable(id, reference);
            if let Some(value_type) = found.value_type
                && !renders_as_text(value_type)
            {
                self.issues.push(GraphIssue::coded(
                    Some(id),
                    "condition-invalid",
                    format!(
                        "{{{{ {reference} }}}} is a {} value and cannot be compared",
                        value_type.name()
                    ),
                ));
            }
        }
    }

    /// A text shown to the user (a prompt, a label): length and
    /// placeholders, which must not show a sensitive value.
    fn prompt_text(&mut self, id: &NodeId, what: &str, value: &str, required: bool) {
        use super::interactive::MAX_PROMPT;
        if required && value.trim().is_empty() {
            self.issues
                .push(GraphIssue::error(Some(id), format!("{what} is empty")));
        }
        if value.chars().count() > MAX_PROMPT {
            self.issues.push(GraphIssue::error(
                Some(id),
                format!("{what} is longer than {MAX_PROMPT} characters"),
            ));
        }
        if value.contains("{{") {
            let mapping = Mapping::Template {
                template: value.to_owned(),
            };
            if self.check_mapping(id, &mapping) {
                self.issues.push(GraphIssue::error(
                    Some(id),
                    format!("{what} shows a sensitive value; it cannot be shown to the user"),
                ));
            }
        }
    }

    /// A port that ends the run's path when it is taken, reported once.
    fn unconnected(&mut self, id: &NodeId, port: Port, message: &str) {
        if !self.graph.outgoing(id).any(|e| e.port == port) {
            self.issues.push(GraphIssue::coded_warning(
                Some(id),
                "branch-unconnected",
                message,
            ));
        }
    }

    /// A data source of options (Dynamic Choice, a checklist's items):
    /// its configuration and its reference; `true` if the data is
    /// sensitive.
    fn dynamic_source(&mut self, id: &NodeId, source: &super::decision::DynamicSource) -> bool {
        for problem in super::decision::configuration_problems(source) {
            self.issues
                .push(GraphIssue::coded(Some(id), "pointer-invalid", problem));
        }
        match &source.source {
            super::decision::ChoiceSource::Output { reference } => {
                self.check_reference(id, reference)
            }
            super::decision::ChoiceSource::Variable { reference } => {
                let found = self.check_variable(id, reference);
                if let Some(value_type) = found.value_type
                    && !renders_as_text(value_type)
                {
                    self.issues.push(GraphIssue::coded(
                        Some(id),
                        "reference-undefined",
                        format!(
                            "{{{{ {reference} }}}} is a {} value and holds no options",
                            value_type.name()
                        ),
                    ));
                }
                found.sensitive
            }
        }
    }

    /// A Dynamic Choice: prompt, source, limits and declassification.
    fn dynamic_choice(&mut self, id: &NodeId, choice: &super::decision::DynamicChoice) {
        self.prompt_text(id, "the question", &choice.prompt, true);
        self.prompt_text(id, "the description", &choice.description, false);
        let sensitive = self.dynamic_source(id, &choice.options);
        let private_data = matches!(
            &choice.options.source,
            super::decision::ChoiceSource::Output { reference }
                if super::private_data_output(self.graph, self.profile, self.registry, reference)
        );
        if sensitive && !private_data {
            // A secret (a sensitive answer, variable, input, called
            // workflow's or plugin's output) is never shown, whatever the
            // node allows: the flag admits only private data a program or
            // service returned (a command's output, a response body).
            self.issues.push(GraphIssue::coded(
                Some(id),
                "choice-sensitive-source",
                "the options come from a secret (a sensitive answer, variable, input or output), which is never shown",
            ));
        } else if sensitive && !choice.shows_sensitive_source {
            self.issues.push(GraphIssue::coded(
                Some(id),
                "choice-sensitive-source",
                "the options come from a value kept out of history (such as a command's output); allow showing values from it as options",
            ));
        }
        if !choice.multiple && (choice.min.is_some() || choice.max.is_some()) {
            self.issues.push(GraphIssue::error(
                Some(id),
                "limits apply to questions with several answers",
            ));
        }
        if let (Some(min), Some(max)) = (choice.min, choice.max)
            && min > max
        {
            self.issues.push(GraphIssue::error(
                Some(id),
                "the least number of choices is above the most",
            ));
        }
        self.unconnected(
            id,
            Port::Empty,
            "when there are no options the run fails; connect `empty` to handle it",
        );
        self.unconnected(
            id,
            Port::Error,
            "when the options cannot be read the run fails; connect `error` to handle it",
        );
    }

    /// A Run Command node: its mappings, limits, and what can be told
    /// without this computer: no secret as an argument, no interpolated
    /// argument to a shell typed into the command.
    fn command_node(&mut self, id: &NodeId, command: &super::command::CommandNode) {
        use super::command::{MAX_COMMAND_SECONDS, MAX_OUTPUT_KIB};
        let lines = ParameterKind::Lines {
            item_label: None,
            max_items: Some(super::command::MAX_COMMAND_ITEMS),
            max_length: Some(super::command::MAX_COMMAND_ITEM_CHARS),
        };
        let mut sensitive = self.check_typed_mapping(id, "command", &command.command, &lines);
        if let Mapping::Variable { reference, .. } = &command.command
            && self.peek_type(reference) == Some(VariableType::SecretRef)
        {
            sensitive = true;
        }
        if let Mapping::Template { template } = &command.command {
            let mut lines = template.lines();
            let program = lines.next().unwrap_or_default().trim();
            let interpolated = lines.any(|line| line.contains("{{"));
            if !program.contains("{{")
                && interpolated
                && crate::script_grants::runs_what_arguments_say(program)
            {
                self.issues.push(GraphIssue::coded(
                    Some(id),
                    "command-shell-interpolation",
                    "a shell or a program that runs its arguments cannot take values from variables or earlier nodes",
                ));
            }
            if !program.contains("{{")
                && matches!(
                    crate::script_grants::command_class(program),
                    crate::script_grants::CommandClass::ContainerRuntime
                        | crate::script_grants::CommandClass::Elevation
                )
            {
                self.issues.push(GraphIssue::coded(
                    Some(id),
                    "command-denied-class",
                    "this program never runs from a workflow (it gains privileges or runs containers)",
                ));
            }
        }
        if let Some(directory) = &command.working_directory {
            let text = ParameterKind::Text {
                multiline: false,
                max_length: Some(4096),
            };
            sensitive |= self.check_typed_mapping(id, "workingDirectory", directory, &text);
        }
        // A secret or any sensitive value (a sensitive variable, a node
        // output such as a response body) never becomes part of a command
        // line: other programs on this computer can read it.
        if sensitive {
            self.issues.push(GraphIssue::coded(
                Some(id),
                "command-secret",
                "a secret or sensitive value cannot be part of a command or its working folder",
            ));
        }
        if command
            .timeout_seconds
            .is_some_and(|s| s == 0 || s > MAX_COMMAND_SECONDS)
        {
            self.issues.push(GraphIssue::error(
                Some(id),
                format!("a command runs for 1 to {MAX_COMMAND_SECONDS} seconds"),
            ));
        }
        if command
            .max_output_kib
            .is_some_and(|k| k == 0 || k > MAX_OUTPUT_KIB)
        {
            self.issues.push(GraphIssue::error(
                Some(id),
                format!("a command keeps 1 to {MAX_OUTPUT_KIB} KiB of output"),
            ));
        }
        if command.accept_exit_codes.len() > 16 {
            self.issues.push(GraphIssue::error(
                Some(id),
                "at most 16 accepted exit codes",
            ));
        }
        if command.policy.retry.attempts > 0 {
            self.issues.push(GraphIssue::error(
                Some(id),
                "a command is never run again by itself; use `ask` to let the user retry",
            ));
        }
        if command.policy.timeout_ms.is_some() {
            self.issues.push(GraphIssue::error(
                Some(id),
                "set the command's own timeout in seconds",
            ));
        }
        if let Some(confirm) = &command.confirm {
            self.prompt_text(id, "the confirmation", &confirm.prompt, true);
        }
    }

    /// A Build URL node: its parts, and a typed base that is a URL.
    fn build_url(&mut self, id: &NodeId, build: &super::url::BuildUrl) {
        use super::url::{MAX_URL_PARTS, valid_query_name};
        let text = ParameterKind::Text {
            multiline: false,
            max_length: Some(super::url::MAX_URL_CHARS),
        };
        let mut sensitive = self.check_typed_mapping(id, "base", &build.base, &text);
        if let Mapping::Template { template } = &build.base
            && !template.contains("{{")
            && super::url::build(template, build.allow_http, &[], &[], None).is_err()
        {
            self.issues.push(GraphIssue::coded(
                Some(id),
                "url-base-invalid",
                "the base is not an absolute https URL",
            ));
        }
        if build.path.len() > MAX_URL_PARTS || build.query.len() > MAX_URL_PARTS {
            self.issues.push(GraphIssue::error(
                Some(id),
                format!("a URL has at most {MAX_URL_PARTS} path segments and query parameters"),
            ));
        }
        for segment in &build.path {
            sensitive |= self.check_typed_mapping(id, "path", segment, &text);
        }
        for parameter in &build.query {
            if !valid_query_name(&parameter.name) {
                self.issues.push(GraphIssue::error(
                    Some(id),
                    format!("`{}` is not a valid query parameter name", parameter.name),
                ));
            }
            sensitive |= self.check_typed_mapping(id, "query", &parameter.value, &text);
        }
        if let Some(fragment) = &build.fragment {
            sensitive |= self.check_typed_mapping(id, "fragment", fragment, &text);
        }
        if sensitive {
            self.issues.push(GraphIssue::error(
                Some(id),
                "a URL cannot contain a value kept out of history",
            ));
        }
    }

    /// A Wait for Event node.
    fn wait_event(&mut self, id: &NodeId, source: &str, timeout: Option<u32>) {
        if !crate::trigger::is_event_source(source) {
            self.issues.push(GraphIssue::error(
                Some(id),
                format!("`{source}` is not an event source"),
            ));
        } else if !crate::trigger::EVENT_SOURCES.iter().any(|s| s.id == source) {
            self.issues.push(GraphIssue::warning(
                Some(id),
                format!("this DeckPilot knows no event `{source}`; the run would wait for it"),
            ));
        }
        match timeout {
            Some(minutes) if minutes == 0 || minutes > super::interactive::MAX_WAIT_MINUTES => {
                self.issues.push(GraphIssue::error(
                    Some(id),
                    "a wait for an event lasts from 1 minute to 7 days",
                ));
            }
            Some(_) => self.unconnected(
                id,
                Port::Timeout,
                "when no event arrives in time the run ends here; connect `timeout`",
            ),
            None => {}
        }
    }

    /// A State Transition node: a declared target some transition reaches.
    fn transition(&mut self, id: &NodeId, to: &str) {
        let Some(states) = self.states else {
            self.issues.push(GraphIssue::coded(
                Some(id),
                "state-unknown",
                "this workflow declares no states",
            ));
            return;
        };
        if states.state(to).is_none() {
            self.issues.push(GraphIssue::coded(
                Some(id),
                "state-unknown",
                format!("the state `{to}` is not declared"),
            ));
        } else if !states.transitions.iter().any(|t| t.to == to) {
            self.issues.push(GraphIssue::coded_warning(
                Some(id),
                "transition-invalid",
                format!("no declared transition leads to `{to}`"),
            ));
        }
        self.unconnected(
            id,
            Port::Error,
            "when the transition is not allowed the run fails; connect `error` to handle it",
        );
    }

    /// The workflow's business states, transitions and their actions.
    fn state_declarations(&mut self, owner: WorkflowId) {
        let Some(states) = self.states else {
            return;
        };
        for (code, message) in states.problems() {
            self.issues.push(GraphIssue::coded(None, code, message));
        }
        for key in states.unreachable() {
            self.issues.push(GraphIssue::coded_warning(
                None,
                "state-unknown",
                format!("no transition reaches the state `{key}`"),
            ));
        }
        for transition in &states.transitions {
            if let Some(when) = &transition.when
                && when
                    .references()
                    .iter()
                    .any(|r| matches!(r, VariableRef::Step(_)))
            {
                self.issues.push(GraphIssue::coded(
                    None,
                    "transition-invalid",
                    format!(
                        "the condition of the transition to `{}` reads a node's output; use workflow variables",
                        transition.to
                    ),
                ));
            }
        }
        for workflow in states.on_enter.values().chain(states.on_exit.values()) {
            match self.profile.workflow(*workflow) {
                None => self.issues.push(GraphIssue::coded(
                    None,
                    "transition-invalid",
                    "a state's entry or exit action names a workflow that no longer exists",
                )),
                Some(action) => {
                    if action
                        .graph
                        .as_ref()
                        .is_some_and(WorkflowGraph::is_interactive)
                    {
                        self.issues.push(GraphIssue::coded(
                            None,
                            "transition-invalid",
                            format!(
                                "{} asks questions or waits; it cannot be a state's entry or exit action",
                                action.name
                            ),
                        ));
                    }
                    if let Err(message) = nesting(self.profile, *workflow, &mut vec![owner]) {
                        self.issues
                            .push(GraphIssue::coded(None, "transition-invalid", message));
                    }
                }
            }
        }
    }

    fn action_node(
        &mut self,
        id: &NodeId,
        action: crate::ActionInstanceId,
        overrides: &crate::ActionParameters,
        mappings: &BTreeMap<String, Mapping>,
        policy: super::ErrorPolicy,
    ) {
        let Some(instance) = self.profile.action(action) else {
            self.issues.push(GraphIssue::error(
                Some(id),
                "the action no longer exists in this profile",
            ));
            return;
        };
        let Some(definition) = self.definition(id, &instance.action_type, &instance.name) else {
            return;
        };
        for key in overrides.iter().map(|(key, _)| key) {
            if !definition.parameters.iter().any(|spec| &spec.key == key) {
                self.issues.push(GraphIssue::error(
                    Some(id),
                    format!("`{key}` is not a parameter of {}", definition.name),
                ));
            }
        }
        self.invocation(
            id,
            definition,
            (&instance.parameters.overlay(overrides), overrides),
            mappings,
            policy,
        );
    }

    /// The action type, or an issue saying why it cannot run.
    fn definition(
        &mut self,
        id: &NodeId,
        action_type: &crate::ActionTypeId,
        name: &str,
    ) -> Option<&'a crate::ActionType> {
        let registry = self.registry;
        let definition = registry.definition(action_type);
        if definition.is_none() {
            let reason = registry
                .unavailable_reason(action_type)
                .unwrap_or("its action type is not available");
            self.issues.push(GraphIssue::coded(
                Some(id),
                super::ACTION_UNSUPPORTED,
                format!("{name}: {reason}"),
            ));
        }
        definition
    }

    /// The checks of an action node: the configured parameters (the
    /// instance's with the node's `overrides`), the mappings (each against
    /// the kind of the parameter it fills) and the error policy.
    fn invocation(
        &mut self,
        id: &NodeId,
        definition: &crate::ActionType,
        (configured, overrides): (&crate::ActionParameters, &crate::ActionParameters),
        mappings: &BTreeMap<String, Mapping>,
        policy: super::ErrorPolicy,
    ) {
        for key in mappings.keys() {
            if !definition.parameters.iter().any(|spec| &spec.key == key) {
                self.issues.push(GraphIssue::error(
                    Some(id),
                    format!("`{key}` is not a parameter of {}", definition.name),
                ));
            }
        }
        // A required parameter supplied by a mapping is filled in at run
        // time and checked then. For node-output mappings this ends the
        // checks, as it always has, so graphs that ran before keep running;
        // variable references (which no earlier graph contains) are still
        // checked.
        let mut stopped = false;
        match definition.normalize(configured) {
            Err(errors) => {
                let mut only_missing = true;
                for error in errors {
                    if let crate::ParameterError::Missing(key) = &error {
                        if mappings.contains_key(key) {
                            stopped = true;
                            break;
                        }
                        if overrides.get(key).is_some() {
                            // An override is a value: a blank one for a
                            // required parameter is refused, as for a
                            // binding or a step.
                            self.issues
                                .push(GraphIssue::error(Some(id), error.to_string()));
                        } else {
                            // A draft (`crate::completeness`): saved, not run.
                            self.issues
                                .push(GraphIssue::incomplete(id, key, error.to_string()));
                        }
                        continue;
                    }
                    only_missing = false;
                    self.issues
                        .push(GraphIssue::error(Some(id), error.to_string()));
                }
                // A draft node: what the handler refuses among the values
                // that are there, as saving a draft action does. Only for
                // nodes with nothing but unmapped missing values, which
                // never ran, so no graph that ran before changes.
                if !stopped
                    && only_missing
                    && let Err(crate::RegistryError::InvalidParameters(problems)) =
                        self.registry.normalize_draft(&definition.id, configured)
                {
                    for problem in problems {
                        self.issues
                            .push(GraphIssue::error(Some(id), problem.to_string()));
                    }
                }
            }
            // What the handler refuses beyond the schema (a parameter an
            // aliased plugin cannot be given), as saving the action would.
            Ok(normalized) => {
                for error in self
                    .registry
                    .validate_parameters(&definition.id, &normalized)
                {
                    self.issues
                        .push(GraphIssue::error(Some(id), error.to_string()));
                }
            }
        }
        for (key, mapping) in mappings {
            if stopped && !reads_variables(mapping) {
                continue;
            }
            match definition.parameters.iter().find(|spec| &spec.key == key) {
                Some(spec) => {
                    self.check_typed_mapping(id, key, mapping, &spec.kind);
                }
                // Reported above; its references are still checked.
                None => {
                    self.check_mapping(id, mapping);
                }
            }
        }
        if stopped {
            return;
        }
        if policy.retry.attempts > MAX_RETRIES {
            self.issues.push(GraphIssue::error(
                Some(id),
                format!("at most {MAX_RETRIES} retries"),
            ));
        }
        if policy.retry.attempts > 0 && !definition.node.retry_safe {
            self.issues.push(GraphIssue::error(
                Some(id),
                format!("{} cannot be retried safely", definition.name),
            ));
        }
        if policy
            .timeout_ms
            .is_some_and(|ms| ms == 0 || ms > MAX_TIMEOUT_MS)
        {
            self.issues.push(GraphIssue::error(
                Some(id),
                "the timeout must be between 1 ms and 10 minutes",
            ));
        }
    }
}

/// How deeply `workflow` nests other workflows through Loop and Call
/// nodes; an error for recursion (direct or through other workflows) or a
/// missing workflow. `path` holds the workflows above.
fn nesting(
    profile: &Profile,
    workflow: WorkflowId,
    path: &mut Vec<WorkflowId>,
) -> Result<usize, String> {
    if path.contains(&workflow) {
        return Err("this would run the workflow inside itself".to_owned());
    }
    let Some(definition) = profile.workflow(workflow) else {
        return Err("the workflow to run does not exist in this profile".to_owned());
    };
    let Some(graph) = &definition.graph else {
        return Ok(1);
    };
    path.push(workflow);
    let mut depth = 1;
    for node in &graph.nodes {
        if let NodeKind::Loop {
            workflow: inner, ..
        }
        | NodeKind::Call {
            workflow: inner, ..
        } = node.kind
        {
            depth = depth.max(1 + nesting(profile, inner, path)?);
        }
    }
    path.pop();
    Ok(depth)
}

/// Whether `mapping` reads anything other than node outputs: a shape that
/// did not exist before variable references.
fn reads_variables(mapping: &Mapping) -> bool {
    mapping
        .references()
        .is_ok_and(|refs| refs.iter().any(|r| !matches!(r, VariableRef::Step(_))))
        || matches!(mapping, Mapping::Variable { .. })
}

/// Whether a value of `value_type` can be inserted into text.
fn renders_as_text(value_type: VariableType) -> bool {
    !matches!(
        value_type,
        VariableType::SecretRef | VariableType::Resource { .. }
    )
}

/// What a parameter of `kind` expects, for messages.
fn expects(kind: &ParameterKind) -> &'static str {
    match kind {
        ParameterKind::Text { .. }
        | ParameterKind::Lines { .. }
        | ParameterKind::Pairs { .. }
        | ParameterKind::Code { .. } => "text",
        ParameterKind::Integer { .. } => "a whole number",
        ParameterKind::Boolean => "true or false",
        ParameterKind::Choice { .. } => "one of its choices",
        ParameterKind::Resource { .. } => "a resource",
        ParameterKind::Project => "a project",
        ParameterKind::Credential => "a credential",
        ParameterKind::Script => "a script",
    }
}

fn output_name(kind: ValueKind) -> &'static str {
    match kind {
        ValueKind::Text => "text",
        ValueKind::Integer => "a whole number",
        ValueKind::Boolean => "true or false",
        ValueKind::Path => "a path",
        ValueKind::Url => "a URL",
        ValueKind::ProjectKey => "a project key",
    }
}

/// Whether an output of `output` kind can ever convert to a parameter of
/// `kind` (outputs are text; whether a given text converts is known only
/// at run time).
fn output_fits(output: ValueKind, kind: &ParameterKind) -> bool {
    match kind {
        ParameterKind::Integer { .. } => {
            !matches!(output, ValueKind::Boolean | ValueKind::ProjectKey)
        }
        ParameterKind::Boolean => !matches!(output, ValueKind::Integer | ValueKind::ProjectKey),
        ParameterKind::Project => !matches!(output, ValueKind::Integer | ValueKind::Boolean),
        _ => true,
    }
}
