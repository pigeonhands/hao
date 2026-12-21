//! Attaching a standalone Portable PDB's debug info to a loaded [`Module`].
//!
//! [`PortablePdb`](crate::dotnet::PortablePdb) reads a `.pdb` as raw rows keyed
//! by IL byte offset and MethodDef RID. This turns those into the
//! [`MethodDebug`] model hung off each [`MethodBody`](crate::dotnet::il::MethodBody):
//! sequence points and scope bounds are mapped from IL offsets back to
//! instruction indices (via [`body_il_offsets`]), so they survive later edits
//! the same way freshly-emitted debug info does.

use std::collections::{HashMap, HashSet};

use crate::{
    dotnet::{
        entries::{Entry, Method},
        il::{body_il_offsets, LocalScope, LocalVariable, MethodDebug, SequencePoint},
        PortablePdb,
    },
    error::{HaoError, Result},
};

use super::{Module, ModuleLoadOptions};

impl Module {
    /// Loads a module from its PE bytes and attaches the debug info from its
    /// standalone Portable PDB, in one step. See [`attach_pdb`](Self::attach_pdb).
    pub fn from_bytes_with_pdb(
        pe: &[u8],
        pdb: &[u8],
        options: ModuleLoadOptions,
    ) -> Result<Module> {
        let mut module = Module::from_bytes_with_options(pe, options)?;
        module.attach_pdb(pdb)?;
        Ok(module)
    }

    /// Reads debug info from a standalone Portable PDB and attaches it to this
    /// module's methods, filling each [`MethodBody::debug`](crate::dotnet::il::MethodBody::debug).
    ///
    /// The PDB's MethodDebugInformation table is indexed 1:1 with the PE's
    /// MethodDef table, so a row is matched to the method loaded from the same
    /// MethodDef row (whatever its [`rid`](Entry::rid) says now).
    /// Methods with no debug info, or with no loaded body to resolve offsets
    /// against, are left untouched. A method whose points span several source
    /// documents keeps the one its points start in; points in the others stay
    /// as hidden points. Errors if a sequence point or scope bound does not land
    /// on an instruction boundary.
    pub fn attach_pdb(&mut self, pdb: &[u8]) -> Result<()> {
        let pdb = PortablePdb::from_bytes(pdb)?;
        let documents = pdb.documents();
        let scopes = pdb.local_scopes();
        let locals = pdb.local_variables();

        // Match rows to the methods loaded from them, still in this module,
        // whatever their public rids say now.
        let current_methods: HashSet<usize> = self.iter_methods().map(|m| m.key()).collect();
        let methods: HashMap<u32, Entry<Method>> = self
            .original_rows
            .methods
            .iter()
            .enumerate()
            .filter_map(|(index, row)| Some((index as u32 + 1, row.upgrade()?)))
            .filter(|(_, method)| current_methods.contains(&method.key()))
            .collect();

        // Each LocalScope's locals are the LocalVariable run from its
        // `variable_list` up to the next scope's (the ECMA list-column pattern).
        let scope_locals: Vec<Vec<LocalVariable>> = (0..scopes.len())
            .map(|p| {
                let start =
                    (scopes[p].variable_list.0.saturating_sub(1) as usize).min(locals.len());
                let end = scopes
                    .get(p + 1)
                    .map(|s| s.variable_list.0.saturating_sub(1) as usize)
                    .unwrap_or(locals.len())
                    .clamp(start, locals.len());
                locals[start..end]
                    .iter()
                    .map(|lv| {
                        Ok(LocalVariable {
                            index: lv.index,
                            name: pdb.strings().read_string(lv.name.0)?.to_string(),
                        })
                    })
                    .collect::<Result<Vec<_>>>()
            })
            .collect::<Result<Vec<_>>>()?;

        // Scope rows by their method's MethodDef row.
        let mut scopes_by_method: HashMap<u32, Vec<usize>> = HashMap::new();
        for (p, scope) in scopes.iter().enumerate() {
            scopes_by_method.entry(scope.method.0).or_default().push(p);
        }

        for (i, method_debug) in pdb.method_debug_information().iter().enumerate() {
            let rid = i as u32 + 1;
            let Some(method) = methods.get(&rid) else {
                continue;
            };

            let sequence_points = pdb.sequence_points(method_debug)?;
            let scope_indices: &[usize] = scopes_by_method.get(&rid).map_or(&[], Vec::as_slice);
            if sequence_points.is_empty() && scope_indices.is_empty() {
                continue;
            }

            // The model keeps one document per method: the row's, or for a
            // method spanning several, the one its points start in.
            let document_rid = match method_debug.document.0 {
                0 => sequence_points.first().map_or(0, |p| p.document),
                rid => rid,
            };
            let document = match document_rid {
                0 => None,
                rid => documents
                    .get(rid as usize - 1)
                    .map(|d| pdb.document(d))
                    .transpose()?,
            };

            let mut guard = method.get_mut();
            let Some(body) = guard.body.as_mut() else {
                continue;
            };
            let offsets = body_il_offsets(body)?;
            // Offsets only grow: every instruction takes at least a byte.
            let index_of = |offset: u32| {
                offsets.binary_search(&offset).map_err(|_| {
                    HaoError::BadImageFormat("PDB IL offset is not on an instruction boundary")
                })
            };

            let points = sequence_points
                .iter()
                .map(|p| {
                    // A point in another document would be read against the
                    // method's one, so it keeps its IL boundary but no source.
                    Ok(SequencePoint {
                        instruction: index_of(p.il_offset)?,
                        span: p.span.filter(|_| p.document == document_rid),
                    })
                })
                .collect::<Result<Vec<_>>>()?;

            let model_scopes = scope_indices
                .iter()
                .map(|&p| {
                    let scope = &scopes[p];
                    Ok(LocalScope {
                        start: index_of(scope.start_offset)?,
                        end: index_of(scope.start_offset.saturating_add(scope.length))?,
                        locals: scope_locals[p].clone(),
                    })
                })
                .collect::<Result<Vec<_>>>()?;

            body.debug = Some(MethodDebug {
                document,
                sequence_points: points,
                scopes: model_scopes,
            });
        }

        Ok(())
    }
}
