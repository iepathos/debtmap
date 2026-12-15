//! Basic graph operations for adding and querying nodes and edges

use super::types::{
    CallEdgeEvidence, CallEdgeProvenance, CallGraph, CallType, FunctionCall, FunctionId,
    FunctionNode, ResolutionOutcome,
};
use crate::collections::{HashSet, Vector};
use foldhash::HashMap;
use foldhash::HashSetExt;
use std::cmp::Ordering;
use std::path::{Path, PathBuf};

impl CallGraph {
    fn canonical_id(&self, func_id: &FunctionId) -> FunctionId {
        self.find_function(func_id)
            .unwrap_or_else(|| func_id.clone())
    }

    fn exact_callees(&self, func_id: &FunctionId) -> impl Iterator<Item = FunctionId> + '_ {
        self.callee_index
            .get(func_id)
            .into_iter()
            .flat_map(|ids| ids.iter().cloned())
    }

    fn exact_callers(&self, func_id: &FunctionId) -> impl Iterator<Item = FunctionId> + '_ {
        self.caller_index
            .get(func_id)
            .into_iter()
            .flat_map(|ids| ids.iter().cloned())
    }

    fn sorted_callees(&self, func_id: &FunctionId) -> Vec<FunctionId> {
        let mut callees: Vec<_> = self.exact_callees(func_id).collect();
        callees.sort();
        callees
    }
}

fn file_ord(left: &Path, right: &Path) -> Ordering {
    if left.as_os_str() == right.as_os_str() {
        Ordering::Equal
    } else {
        left.cmp(right)
    }
}

impl CallGraph {
    pub fn merge(&mut self, other: CallGraph) {
        // Merge nodes (use add_function to maintain indexes)
        // Sort nodes for deterministic merging order (Spec 214 fix)
        let mut sorted_nodes: Vec<_> = other.nodes.into_iter().collect();
        sorted_nodes.sort_by(|a, b| a.0.cmp(&b.0));

        for (id, node) in sorted_nodes {
            self.add_function_with_evidence(
                id,
                node.effective_role_evidence(),
                node.complexity,
                node._lines,
            );
        }

        for evidence in other.edge_evidence {
            self.add_call_with_evidence(evidence);
        }
        for call in other.edges {
            if !self.edge_set.contains(&call) {
                self.add_call(call);
            }
        }
        for call in other.uncertain_calls {
            self.record_uncertain_call(call);
        }
        for (id, assessment) in other.effect_assessments {
            self.record_effect_assessment(id, assessment);
        }
        // Merging may introduce a previously unavailable dependency body.
        self.effect_assessments_propagated = false;
    }

    pub fn add_function(
        &mut self,
        id: FunctionId,
        is_entry_point: bool,
        is_test: bool,
        complexity: u32,
        lines: usize,
    ) {
        let roles = crate::analysis::role_policy::CodeRoles {
            is_test,
            is_entry_point,
            ..crate::analysis::role_policy::CodeRoles::default()
        };
        self.add_function_with_roles(id, roles, complexity, lines);
    }

    pub fn add_function_with_roles(
        &mut self,
        id: FunctionId,
        roles: crate::analysis::role_policy::CodeRoles,
        complexity: u32,
        lines: usize,
    ) {
        self.add_function_with_evidence(
            id,
            crate::analysis::role_policy::evidence_from_roles(roles),
            complexity,
            lines,
        );
    }

    pub fn add_function_with_evidence(
        &mut self,
        id: FunctionId,
        evidence: crate::analysis::role_policy::RoleEvidence,
        complexity: u32,
        lines: usize,
    ) {
        let evidence = self
            .nodes
            .get(&id)
            .map(|node| {
                crate::analysis::role_policy::merge_evidence(
                    &node.effective_role_evidence(),
                    &evidence,
                )
            })
            .unwrap_or(evidence);
        let roles = crate::analysis::role_policy::classify_roles(&evidence);
        let node = FunctionNode {
            id: id.clone(),
            role_evidence: evidence,
            roles,
            is_entry_point: roles.is_entry_point,
            is_test: roles.is_test,
            complexity,
            _lines: lines,
        };
        if self.nodes.insert(id.clone(), node).is_some() {
            return;
        }
        self.invalidate_ordered_function_ids();

        // Populate fuzzy index (name + file)
        let fuzzy_key = id.fuzzy_key();
        self.fuzzy_index
            .entry(fuzzy_key)
            .or_default()
            .push(id.clone());

        // Populate name index (name only)
        let normalized_name = FunctionId::normalize_name(&id.name);
        self.name_index.entry(normalized_name).or_default().push(id);
    }

    pub fn add_role_evidence(
        &mut self,
        id: &FunctionId,
        evidence: crate::analysis::role_policy::RoleEvidence,
    ) {
        let Some(node) = self.nodes.get_mut(id) else {
            return;
        };
        node.role_evidence =
            crate::analysis::role_policy::merge_evidence(&node.role_evidence, &evidence);
        node.roles = crate::analysis::role_policy::classify_roles(&node.role_evidence);
        node.is_entry_point = node.roles.is_entry_point;
        node.is_test = node.roles.is_test;
    }

    pub fn add_call(&mut self, call: FunctionCall) {
        self.add_call_with_evidence(CallEdgeEvidence {
            call,
            provenance: CallEdgeProvenance::Legacy,
            confidence: 0,
            call_site: None,
        });
    }

    pub fn add_call_with_evidence(&mut self, mut evidence: CallEdgeEvidence) {
        evidence.confidence = evidence.confidence.min(100);
        let call = evidence.call.clone();
        let caller = call.caller.clone();
        let callee = call.callee.clone();

        if self.edge_set.insert(call.clone()) {
            self.edges.push(call);
            self.invalidate_caller_file_counts();
        }
        if self.evidence_set.insert(evidence.clone()) {
            self.edge_evidence.push(evidence);
        }

        self.callee_index
            .entry(caller.clone())
            .or_default()
            .insert(callee.clone());

        self.caller_index.entry(callee).or_default().insert(caller);
    }

    /// Add an edge only for a uniquely resolved target already present in the graph.
    pub fn add_resolution(
        &mut self,
        caller: FunctionId,
        call_type: CallType,
        outcome: ResolutionOutcome,
    ) -> bool {
        let ResolutionOutcome::Resolved {
            target,
            provenance,
            confidence,
            call_site,
        } = outcome
        else {
            return false;
        };
        if !self.nodes.contains_key(&caller) || !self.nodes.contains_key(&target) {
            return false;
        }
        self.add_call_with_evidence(CallEdgeEvidence {
            call: FunctionCall {
                caller,
                callee: target,
                call_type,
            },
            provenance,
            confidence,
            call_site,
        });
        true
    }

    pub fn edge_evidence(&self) -> impl Iterator<Item = &CallEdgeEvidence> {
        self.edge_evidence.iter()
    }

    pub fn add_call_parts(&mut self, caller: FunctionId, callee: FunctionId, call_type: CallType) {
        self.add_call(FunctionCall {
            caller,
            callee,
            call_type,
        });
    }

    pub fn get_callees(&self, func_id: &FunctionId) -> Vec<FunctionId> {
        // Use fuzzy matching to find the canonical FunctionId in the graph
        // This handles cases where the query FunctionId might have a different
        // module_path or slight variations (e.g., from FunctionMetrics vs call graph extraction)
        let canonical_func_id = self
            .find_function(func_id)
            .unwrap_or_else(|| func_id.clone());

        let mut callees: Vec<FunctionId> = self
            .callee_index
            .get(&canonical_func_id)
            .map(|set| set.iter().cloned().collect())
            .unwrap_or_default();

        // Sort for deterministic traversal (Spec 214 fix)
        callees.sort();

        callees
    }

    pub fn get_callees_exact(&self, func_id: &FunctionId) -> Vec<FunctionId> {
        let mut callees: Vec<FunctionId> = self
            .callee_index
            .get(func_id)
            .map(|set| set.iter().cloned().collect())
            .unwrap_or_default();

        callees.sort();
        callees
    }

    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    pub fn get_callers(&self, func_id: &FunctionId) -> Vec<FunctionId> {
        // Use fuzzy matching to find the canonical FunctionId in the graph
        // This handles cases where the query FunctionId might have a different
        // module_path or slight variations (e.g., from FunctionMetrics vs call graph extraction)
        let canonical_func_id = self
            .find_function(func_id)
            .unwrap_or_else(|| func_id.clone());

        let mut callers: Vec<FunctionId> = self
            .caller_index
            .get(&canonical_func_id)
            .map(|set| set.iter().cloned().collect())
            .unwrap_or_default();

        // Sort for deterministic traversal (Spec 214 fix)
        callers.sort();

        callers
    }

    pub fn get_callers_exact(&self, func_id: &FunctionId) -> Vec<FunctionId> {
        let mut callers: Vec<FunctionId> = self
            .caller_index
            .get(func_id)
            .map(|set| set.iter().cloned().collect())
            .unwrap_or_default();

        callers.sort();
        callers
    }

    pub fn get_dependency_count(&self, func_id: &FunctionId) -> usize {
        self.get_callers(func_id).len()
    }

    /// Get all functions in the graph, in `FunctionId` order.
    pub fn get_all_functions(&self) -> impl Iterator<Item = &FunctionId> {
        let ordered = self.ordered_function_ids();
        let mut funcs = Vec::with_capacity(ordered.len());
        for id in ordered.iter() {
            if let Some((key, _)) = self.nodes.get_key_value(id) {
                funcs.push(key);
            }
        }
        funcs.into_iter()
    }

    /// Functions in `file`, in the same order as [`Self::get_all_functions`].
    pub(crate) fn ids_in_file(&self, file: &Path) -> Vec<FunctionId> {
        let ids = self.ordered_function_ids();
        let start = ids.partition_point(|id| file_ord(&id.file, file).is_lt());
        let end = ids.partition_point(|id| file_ord(&id.file, file).is_le());
        ids[start..end].to_vec()
    }

    /// Get function info
    pub fn get_function_info(&self, func_id: &FunctionId) -> Option<(bool, bool, u32, usize)> {
        self.nodes.get(func_id).map(|node| {
            (
                node.is_entry_point,
                node.is_test,
                node.complexity,
                node._lines,
            )
        })
    }

    pub fn get_roles(
        &self,
        func_id: &FunctionId,
    ) -> Option<crate::analysis::role_policy::CodeRoles> {
        self.nodes.get(func_id).map(|node| node.roles)
    }

    pub fn get_role_evidence(
        &self,
        func_id: &FunctionId,
    ) -> Option<&crate::analysis::role_policy::RoleEvidence> {
        self.nodes.get(func_id).map(|node| &node.role_evidence)
    }

    /// Mark a function as being reachable through trait dispatch
    /// This helps reduce false positives in dead code detection
    pub fn mark_as_trait_dispatch(&mut self, func_id: FunctionId) {
        if !self.nodes.contains_key(&func_id) {
            log::debug!("Unmatched trait enhancement metadata: {func_id:?}");
            return;
        }
        self.add_role_evidence(
            &func_id,
            crate::analysis::role_policy::evidence_from_roles(
                crate::analysis::role_policy::CodeRoles {
                    is_entry_point: true,
                    ..Default::default()
                },
            ),
        );
    }

    pub fn is_entry_point(&self, func_id: &FunctionId) -> bool {
        self.nodes
            .get(func_id)
            .map(|n| n.is_entry_point)
            .unwrap_or(false)
    }

    pub fn is_test_function(&self, func_id: &FunctionId) -> bool {
        self.nodes.get(func_id).map(|n| n.is_test).unwrap_or(false)
    }

    pub fn has_test_function_named(&self, name: &str) -> bool {
        let normalized_name = FunctionId::normalize_name(name);

        if self
            .name_index
            .get(&normalized_name)
            .is_some_and(|candidates| candidates.iter().any(|id| self.is_test_function(id)))
        {
            return true;
        }

        let suffix_pattern = format!("::{}", normalized_name);
        self.nodes
            .keys()
            .any(|id| id.name.ends_with(&suffix_pattern) && self.is_test_function(id))
    }

    // String-based convenience methods for critical path analysis

    /// Add an edge between two functions by name (used by critical path analyzer)
    pub fn add_edge_by_name(&mut self, from: String, to: String, file: PathBuf) {
        // Create simplified FunctionIds for string-based access
        let from_id = FunctionId::new(
            file.clone(),
            from,
            0, // Use 0 for string-based lookups
        );
        let to_id = FunctionId::new(file.clone(), to, 0);

        // Ensure both nodes exist
        if !self.nodes.contains_key(&from_id) {
            self.add_function(from_id.clone(), false, false, 0, 0);
        }
        if !self.nodes.contains_key(&to_id) {
            self.add_function(to_id.clone(), false, false, 0, 0);
        }

        // Add the call
        self.add_call(FunctionCall {
            caller: from_id,
            callee: to_id,
            call_type: CallType::Direct,
        });
    }

    /// Get callees by function name (returns function names)
    pub fn get_callees_by_name(&self, function: &str) -> Vec<String> {
        // Find all nodes with this function name
        let mut results: Vec<String> = self
            .nodes
            .keys()
            .filter(|id| id.name == function)
            .flat_map(|id| self.get_callees(id))
            .map(|id| id.name.clone())
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();

        results.sort();
        results
    }

    /// Get callers by function name (returns function names)
    pub fn get_callers_by_name(&self, function: &str) -> Vec<String> {
        // Find all nodes with this function name
        let mut results: Vec<String> = self
            .nodes
            .keys()
            .filter(|id| id.name == function)
            .flat_map(|id| self.get_callers(id))
            .map(|id| id.name.clone())
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();

        results.sort();
        results
    }

    pub fn get_transitive_callees(
        &self,
        func_id: &FunctionId,
        max_depth: usize,
    ) -> HashSet<FunctionId> {
        let start = self.canonical_id(func_id);
        let mut visited = HashSet::new();
        let mut to_visit = std::collections::VecDeque::new();
        to_visit.push_back((start.clone(), 0));

        while let Some((current, depth)) = to_visit.pop_front() {
            if depth >= max_depth || !visited.insert(current.clone()) {
                continue;
            }
            to_visit.extend(
                self.exact_callees(&current)
                    .filter(|callee| !visited.contains(callee))
                    .map(|callee| (callee, depth + 1)),
            );
        }

        // `start` is the canonical id. A fuzzy query can differ from it, so
        // removing only `func_id` would leave the function in its own results.
        visited.remove(&start);
        visited.remove(func_id);
        visited
    }

    pub fn get_transitive_callers(
        &self,
        func_id: &FunctionId,
        max_depth: usize,
    ) -> HashSet<FunctionId> {
        let start = self.canonical_id(func_id);
        let mut visited = HashSet::new();
        let mut to_visit = std::collections::VecDeque::new();
        to_visit.push_back((start.clone(), 0));

        while let Some((current, depth)) = to_visit.pop_front() {
            if !visited.insert(current.clone()) {
                continue;
            }
            if depth < max_depth {
                to_visit.extend(
                    self.exact_callers(&current)
                        .filter(|caller| !visited.contains(caller))
                        .map(|caller| (caller, depth + 1)),
                );
            }
        }

        visited.remove(&start);
        visited.remove(func_id);
        visited
    }

    pub fn find_entry_points(&self) -> Vec<FunctionId> {
        let mut results: Vec<FunctionId> = self
            .nodes
            .values()
            .filter(|node| node.is_entry_point)
            .map(|node| node.id.clone())
            .collect();
        results.sort();
        results
    }

    pub fn find_all_functions(&self) -> Vec<FunctionId> {
        let mut results: Vec<FunctionId> = self.nodes.keys().cloned().collect();
        results.sort();
        results
    }

    /// Get all functions in a specific file
    pub fn get_functions_by_file(&self, file: &PathBuf) -> Vec<FunctionId> {
        let mut results: Vec<FunctionId> = self
            .nodes
            .keys()
            .filter(|id| &id.file == file)
            .cloned()
            .collect();
        results.sort();
        results
    }

    /// Get all functions with a specific name
    pub fn get_functions_by_name(&self, name: &str) -> Vec<FunctionId> {
        let mut results: Vec<FunctionId> = self
            .nodes
            .keys()
            .filter(|id| id.name == name)
            .cloned()
            .collect();
        results.sort();
        results
    }

    /// Get all functions that have no callers
    pub fn get_functions_with_no_callers(&self) -> Vec<FunctionId> {
        let mut results: Vec<FunctionId> = self
            .nodes
            .keys()
            .filter(|id| {
                !self.caller_index.contains_key(*id)
                    || self.caller_index.get(*id).is_none_or(|set| set.is_empty())
            })
            .cloned()
            .collect();
        results.sort();
        results
    }

    pub fn get_function_calls(&self, func_id: &FunctionId) -> Vec<FunctionCall> {
        let mut results: Vec<FunctionCall> = self
            .edges
            .iter()
            .filter(|call| &call.caller == func_id)
            .cloned()
            .collect();
        results.sort();
        results
    }

    /// Get all function calls in the graph (for testing and debugging)
    pub fn get_all_calls(&self) -> Vec<FunctionCall> {
        let mut results = self.edges.to_vec();
        results.sort();
        results
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// Bridge legacy records only when the exact source identity is unique.
    /// Unlike `find_function`, this never uses proximity or cross-file matching.
    pub(crate) fn find_exact_or_unique_legacy(&self, query: &FunctionId) -> Option<FunctionId> {
        if query.column.is_some() {
            return self.nodes.contains_key(query).then(|| query.clone());
        }
        let mut matches = self
            .fuzzy_index
            .get(&query.fuzzy_key())?
            .iter()
            .filter(|id| {
                id.file == query.file
                    && id.name == query.name
                    && id.line == query.line
                    && (query.module_path.is_empty() || id.module_path == query.module_path)
            });
        let candidate = matches.next()?;
        matches.next().is_none().then(|| candidate.clone())
    }

    /// Find a function using fallback matching strategies
    /// Tries exact match first, then fuzzy match, then name-only match
    pub fn find_function(&self, query: &FunctionId) -> Option<FunctionId> {
        if query.column.is_none()
            && self.fuzzy_index.get(&query.fuzzy_key()).is_some_and(|ids| {
                ids.iter()
                    .filter(|id| id.line == query.line)
                    .take(2)
                    .count()
                    > 1
            })
        {
            return None;
        }
        // 1. Try exact match (most common case)
        if self.nodes.contains_key(query) {
            return Some(query.clone());
        }

        // A known file/name binding stays ambiguous when source locations tie.
        let fuzzy_key = query.fuzzy_key();
        if let Some(candidates) = self.fuzzy_index.get(&fuzzy_key) {
            if candidates.len() == 1
                && (query.column.is_none()
                    || candidates[0].column.is_none()
                    || candidates[0].column == query.column)
            {
                return Some(candidates[0].clone());
            }
            let candidates: Vec<_> = candidates
                .iter()
                .filter(|id| {
                    query.column.is_none() || id.column.is_none() || id.column == query.column
                })
                .cloned()
                .collect();
            return Self::disambiguate_by_line(&candidates, query.line);
        }

        // 3. Try name-only match (cross-file)
        let normalized_name = FunctionId::normalize_name(&query.name);
        if let Some(candidates) = self.name_index.get(&normalized_name) {
            // For name-only matches, prefer same module path if available
            if let Some(best) = Self::disambiguate_by_module(candidates, &query.module_path) {
                return Some(best);
            }
            // If no module path match, try line proximity
            if let Some(best) = Self::disambiguate_by_line(candidates, query.line) {
                return Some(best);
            }
        }

        None
    }

    /// Disambiguate between multiple candidates by line proximity
    fn disambiguate_by_line(candidates: &[FunctionId], target_line: usize) -> Option<FunctionId> {
        let closest = candidates
            .iter()
            .map(|id| target_line.abs_diff(id.line))
            .min()?;
        let mut matching = candidates
            .iter()
            .filter(|id| target_line.abs_diff(id.line) == closest);
        let candidate = matching.next()?;
        matching.next().is_none().then(|| candidate.clone())
    }

    /// Disambiguate between multiple candidates by module path match
    fn disambiguate_by_module(
        candidates: &[FunctionId],
        target_module: &str,
    ) -> Option<FunctionId> {
        let mut matching = candidates
            .iter()
            .filter(|id| id.module_path == target_module);
        let candidate = matching.next()?;
        matching.next().is_none().then(|| candidate.clone())
    }

    /// Find a function at a specific file and line location
    /// Returns the function that contains the given line
    pub fn find_function_at_location(&self, file: &PathBuf, line: usize) -> Option<FunctionId> {
        let functions_in_file = Self::functions_in_file(&self.nodes, file);
        Self::find_best_line_match(&functions_in_file, line)
    }

    /// Pure function to filter functions by file
    pub fn functions_in_file<'a>(
        nodes: &'a HashMap<FunctionId, FunctionNode>,
        file: &PathBuf,
    ) -> Vec<&'a FunctionId> {
        let mut results: Vec<&'a FunctionId> = nodes.keys().filter(|id| &id.file == file).collect();
        results.sort();
        results
    }

    /// Pure function to find the best matching function by line proximity
    pub fn find_best_line_match(
        functions: &[&FunctionId],
        target_line: usize,
    ) -> Option<FunctionId> {
        let nearest = functions
            .iter()
            .filter(|id| id.line <= target_line)
            .map(|id| id.line)
            .max()?;
        let mut matches = functions.iter().filter(|id| id.line == nearest);
        let candidate = matches.next()?;
        matches.next().is_none().then(|| (*candidate).clone())
    }

    /// Check if a function is recursive (calls itself directly or through a cycle)
    ///
    /// Uses iterative DFS with explicit stack to avoid stack overflow on large graphs.
    pub fn is_recursive(&self, func_id: &FunctionId) -> bool {
        let start = self.canonical_id(func_id);
        let mut visited = HashSet::new();
        let mut rec_stack = HashSet::new();
        self.has_cycle_dfs_iterative(&start, &mut visited, &mut rec_stack)
    }

    /// Iterative DFS helper to detect cycles.
    ///
    /// Uses a two-phase approach with explicit stack:
    /// - Enter phase: Mark node as visited, add to recursion stack, schedule children
    /// - Exit phase: Remove node from recursion stack after all children processed
    ///
    /// This avoids stack overflow that can occur with recursive DFS on large graphs.
    fn has_cycle_dfs_iterative(
        &self,
        start: &FunctionId,
        visited: &mut HashSet<FunctionId>,
        rec_stack: &mut HashSet<FunctionId>,
    ) -> bool {
        /// Stack entry state for cycle detection DFS
        enum CycleState {
            Enter(FunctionId),
            Exit(FunctionId),
        }

        let mut stack = Vec::with_capacity(self.nodes.len().min(1024));
        stack.push(CycleState::Enter(start.clone()));

        while let Some(state) = stack.pop() {
            match state {
                CycleState::Enter(node) => {
                    if visited.contains(&node) {
                        continue;
                    }

                    visited.insert(node.clone());
                    rec_stack.insert(node.clone());

                    // Schedule exit (remove from rec_stack) after processing children
                    stack.push(CycleState::Exit(node.clone()));

                    for callee in self.exact_callees(&node) {
                        if rec_stack.contains(&callee) {
                            return true;
                        }
                        if !visited.contains(&callee) {
                            stack.push(CycleState::Enter(callee));
                        }
                    }
                }
                CycleState::Exit(node) => {
                    rec_stack.remove(&node);
                }
            }
        }

        false
    }

    /// Topological sort of functions for bottom-up analysis
    /// Returns functions in dependency order (leaves first, roots last)
    ///
    /// Uses iterative DFS with explicit stack to avoid stack overflow on large graphs.
    pub fn topological_sort(&self) -> Result<Vec<FunctionId>, String> {
        let mut visited = HashSet::new();
        let mut result = Vector::new();

        // Include edge endpoints so callers using `add_call` directly still get
        // a complete dependency ordering.
        let mut nodes: HashSet<FunctionId> = self.nodes.keys().cloned().collect();
        nodes.extend(self.edges.iter().map(|call| call.caller.clone()));
        nodes.extend(self.edges.iter().map(|call| call.callee.clone()));
        let mut nodes: Vec<_> = nodes.into_iter().collect();
        nodes.sort();

        for func_id in &nodes {
            if !visited.contains(func_id) {
                self.topo_sort_dfs_iterative(func_id, &mut visited, &mut result);
            }
        }

        // DFS post-order already gives us leaves first, no need to reverse
        Ok(result.to_vec())
    }

    /// Iterative DFS helper for topological sort.
    ///
    /// Uses a two-phase approach with explicit stack:
    /// - Visit phase: Mark node as visited, schedule children
    /// - Finish phase: Add node to result after all children processed
    ///
    /// This avoids stack overflow that can occur with recursive DFS on large graphs.
    fn topo_sort_dfs_iterative(
        &self,
        start: &FunctionId,
        visited: &mut HashSet<FunctionId>,
        result: &mut Vector<FunctionId>,
    ) {
        /// Stack entry state for topological sort DFS
        enum TopoState {
            Visit(FunctionId),
            Finish(FunctionId),
        }

        let mut stack = Vec::with_capacity(self.nodes.len().min(1024));
        stack.push(TopoState::Visit(start.clone()));

        while let Some(state) = stack.pop() {
            match state {
                TopoState::Visit(node) => {
                    if visited.contains(&node) {
                        continue;
                    }

                    visited.insert(node.clone());

                    // Schedule finish (add to result) after processing children
                    stack.push(TopoState::Finish(node.clone()));

                    for callee in self.sorted_callees(&node) {
                        if !visited.contains(&callee) {
                            stack.push(TopoState::Visit(callee));
                        }
                    }
                }
                TopoState::Finish(node) => {
                    result.push(node);
                }
            }
        }
    }
}

#[cfg(test)]
mod evidence_tests {
    use super::*;

    fn id(name: &str) -> FunctionId {
        FunctionId::new(PathBuf::from("src/lib.rs"), name.into(), 1)
    }

    #[test]
    fn ambiguous_resolution_does_not_create_an_edge() {
        let caller = id("caller");
        let first = id("first");
        let second = id("second");
        let mut graph = CallGraph::new();
        for function in [&caller, &first, &second] {
            graph.add_function(function.clone(), false, false, 1, 1);
        }

        let added = graph.add_resolution(
            caller.clone(),
            CallType::Direct,
            ResolutionOutcome::Ambiguous {
                candidates: vec![first, second],
            },
        );

        assert!(!added);
        assert!(graph.get_callees_exact(&caller).is_empty());
    }

    #[test]
    fn resolved_edge_retains_provenance_and_confidence() {
        let caller = id("caller");
        let callee = id("callee");
        let mut graph = CallGraph::new();
        graph.add_function(caller.clone(), false, false, 1, 1);
        graph.add_function(callee.clone(), false, false, 1, 1);

        assert!(graph.add_resolution(
            caller,
            CallType::Direct,
            ResolutionOutcome::Resolved {
                target: callee,
                provenance: CallEdgeProvenance::ImportResolution,
                confidence: 95,
                call_site: None,
            },
        ));
        let evidence = graph.edge_evidence().next().unwrap();
        assert_eq!(evidence.provenance, CallEdgeProvenance::ImportResolution);
        assert_eq!(evidence.confidence, 95);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn functions_in_file_follows_sorted_order_and_includes_new_ids() {
        let mut graph = CallGraph::new();
        for (file, name, line) in [
            ("src/a.rs", "later", 2),
            ("src/b.rs", "other", 1),
            ("src/a.rs", "early", 1),
        ] {
            graph.add_function(
                FunctionId::new(PathBuf::from(file), name.into(), line),
                false,
                false,
                1,
                1,
            );
        }

        let file = PathBuf::from("src/a.rs");
        let scanned: Vec<_> = graph
            .get_all_functions()
            .filter(|id| id.file == file)
            .cloned()
            .collect();
        assert_eq!(graph.ids_in_file(&file), scanned);
        assert_eq!(
            scanned
                .iter()
                .map(|id| id.name.as_str())
                .collect::<Vec<_>>(),
            ["early", "later"]
        );

        graph.add_function(
            FunctionId::new(file.clone(), "added".into(), 3),
            false,
            false,
            1,
            1,
        );
        assert!(graph.ids_in_file(&file).iter().any(|id| id.name == "added"));
    }

    #[test]
    fn test_exact_lookup() {
        let mut graph = CallGraph::new();
        let func_id = FunctionId::new(PathBuf::from("test.rs"), "foo".to_string(), 100);
        graph.add_function(func_id.clone(), false, false, 5, 10);

        // Exact match should succeed
        let result = graph.find_function(&func_id);
        assert_eq!(result, Some(func_id));
    }

    #[test]
    fn test_fuzzy_lookup_different_line() {
        let mut graph = CallGraph::new();
        let func_id = FunctionId::new(PathBuf::from("test.rs"), "foo".to_string(), 100);
        graph.add_function(func_id.clone(), false, false, 5, 10);

        // Query with different line number should find via fuzzy match
        let query = FunctionId::new(PathBuf::from("test.rs"), "foo".to_string(), 150);
        let result = graph.find_function(&query);
        assert_eq!(result, Some(func_id));
    }

    #[test]
    fn test_fuzzy_lookup_generic_function() {
        let mut graph = CallGraph::new();
        let func_id = FunctionId::new(PathBuf::from("test.rs"), "map".to_string(), 100);
        graph.add_function(func_id.clone(), false, false, 5, 10);

        // Query with generic type parameter should find base function
        let query = FunctionId::new(PathBuf::from("test.rs"), "map<String>".to_string(), 100);
        let result = graph.find_function(&query);
        assert_eq!(result, Some(func_id));
    }

    #[test]
    fn test_name_only_lookup() {
        let mut graph = CallGraph::new();
        let func_id = FunctionId::new(PathBuf::from("test.rs"), "foo".to_string(), 100);
        graph.add_function(func_id.clone(), false, false, 5, 10);

        // Query from different file should find via name-only match
        let query = FunctionId::new(PathBuf::from("other.rs"), "foo".to_string(), 50);
        let result = graph.find_function(&query);
        assert_eq!(result, Some(func_id));
    }

    #[test]
    fn test_disambiguate_by_line_proximity() {
        let mut graph = CallGraph::new();
        let func1 = FunctionId::new(PathBuf::from("test.rs"), "foo".to_string(), 100);
        let func2 = FunctionId::new(PathBuf::from("test.rs"), "foo".to_string(), 200);
        graph.add_function(func1.clone(), false, false, 5, 10);
        graph.add_function(func2.clone(), false, false, 5, 10);

        // Query at line 120 should prefer func1 (closer)
        let query = FunctionId::new(PathBuf::from("test.rs"), "foo".to_string(), 120);
        let result = graph.find_function(&query);
        assert_eq!(result, Some(func1));

        // Query at line 190 should prefer func2 (closer)
        let query = FunctionId::new(PathBuf::from("test.rs"), "foo".to_string(), 190);
        let result = graph.find_function(&query);
        assert_eq!(result, Some(func2));
    }

    #[test]
    fn test_disambiguate_by_module_path() {
        let mut graph = CallGraph::new();
        let func1 = FunctionId::with_module_path(
            PathBuf::from("test.rs"),
            "foo".to_string(),
            100,
            "module1".to_string(),
        );
        let func2 = FunctionId::with_module_path(
            PathBuf::from("other.rs"),
            "foo".to_string(),
            100,
            "module2".to_string(),
        );
        graph.add_function(func1.clone(), false, false, 5, 10);
        graph.add_function(func2.clone(), false, false, 5, 10);

        // Query with module1 should prefer func1
        let query = FunctionId::with_module_path(
            PathBuf::from("another.rs"),
            "foo".to_string(),
            50,
            "module1".to_string(),
        );
        let result = graph.find_function(&query);
        assert_eq!(result, Some(func1));
    }

    #[test]
    fn test_no_match_returns_none() {
        let graph = CallGraph::new();
        let query = FunctionId::new(PathBuf::from("test.rs"), "nonexistent".to_string(), 100);
        let result = graph.find_function(&query);
        assert_eq!(result, None);
    }

    #[test]
    fn test_lookup_chain_short_circuits() {
        let mut graph = CallGraph::new();
        let func_id = FunctionId::new(PathBuf::from("test.rs"), "foo".to_string(), 100);
        graph.add_function(func_id.clone(), false, false, 5, 10);

        // Exact match should be found immediately without fallback
        let result = graph.find_function(&func_id);
        assert_eq!(result, Some(func_id));
    }

    #[test]
    fn test_is_recursive_direct() {
        let mut graph = CallGraph::new();
        let func_id = FunctionId::new(PathBuf::from("test.rs"), "factorial".to_string(), 100);
        graph.add_function(func_id.clone(), false, false, 5, 10);
        graph.add_call(FunctionCall {
            caller: func_id.clone(),
            callee: func_id.clone(),
            call_type: CallType::Direct,
        });

        assert!(graph.is_recursive(&func_id));
    }

    #[test]
    fn test_is_recursive_indirect() {
        let mut graph = CallGraph::new();
        let func_a = FunctionId::new(PathBuf::from("test.rs"), "a".to_string(), 100);
        let func_b = FunctionId::new(PathBuf::from("test.rs"), "b".to_string(), 200);
        graph.add_function(func_a.clone(), false, false, 5, 10);
        graph.add_function(func_b.clone(), false, false, 5, 10);

        // a -> b -> a (cycle)
        graph.add_call(FunctionCall {
            caller: func_a.clone(),
            callee: func_b.clone(),
            call_type: CallType::Direct,
        });
        graph.add_call(FunctionCall {
            caller: func_b.clone(),
            callee: func_a.clone(),
            call_type: CallType::Direct,
        });

        assert!(graph.is_recursive(&func_a));
        assert!(graph.is_recursive(&func_b));
    }

    #[test]
    fn test_topological_sort_simple() {
        let mut graph = CallGraph::new();
        let func_a = FunctionId::new(PathBuf::from("test.rs"), "a".to_string(), 100);
        let func_b = FunctionId::new(PathBuf::from("test.rs"), "b".to_string(), 200);
        let func_c = FunctionId::new(PathBuf::from("test.rs"), "c".to_string(), 300);

        graph.add_function(func_a.clone(), false, false, 5, 10);
        graph.add_function(func_b.clone(), false, false, 5, 10);
        graph.add_function(func_c.clone(), false, false, 5, 10);

        // a -> b -> c (linear dependency)
        graph.add_call(FunctionCall {
            caller: func_a.clone(),
            callee: func_b.clone(),
            call_type: CallType::Direct,
        });
        graph.add_call(FunctionCall {
            caller: func_b.clone(),
            callee: func_c.clone(),
            call_type: CallType::Direct,
        });

        let sorted = graph.topological_sort().unwrap();

        // c should come before b, b before a (dependency order)
        let c_pos = sorted.iter().position(|id| id == &func_c).unwrap();
        let b_pos = sorted.iter().position(|id| id == &func_b).unwrap();
        let a_pos = sorted.iter().position(|id| id == &func_a).unwrap();

        assert!(c_pos < b_pos);
        assert!(b_pos < a_pos);
    }
}
