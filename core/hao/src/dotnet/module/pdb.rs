//! Attaching a standalone Portable PDB's debug info to a loaded [`Module`].
//!
//! [`PortablePdb`](crate::dotnet::PortablePdb) reads a `.pdb` as raw rows keyed
//! by IL byte offset and MethodDef RID. This turns those into the
//! [`MethodDebug`] model hung off each [`MethodBody`](crate::dotnet::il::MethodBody):
//! sequence points and scope bounds are mapped from IL offsets back to
//! instruction indices (via [`body_il_offsets`]), so they survive later edits
//! the same way freshly-emitted debug info does.

use std::collections::HashMap;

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
    /// MethodDef table, so a row is matched to the method with the same RID.
    /// Methods with no debug info, or with no loaded body to resolve offsets
    /// against, are left untouched. Errors if a sequence point or scope bound
    /// does not land on an instruction boundary.
    pub fn attach_pdb(&mut self, pdb: &[u8]) -> Result<()> {
        let pdb = PortablePdb::from_bytes(pdb)?;
        let documents = pdb.documents();
        let scopes = pdb.local_scopes();
        let locals = pdb.local_variables();

        let methods: HashMap<u32, Entry<Method>> = self
            .all_methods()
            .into_iter()
            .map(|m| (m.rid(), m))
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

        for (i, method_debug) in pdb.method_debug_information().iter().enumerate() {
            let rid = i as u32 + 1;
            let Some(method) = methods.get(&rid) else {
                continue;
            };

            let sequence_points = pdb.sequence_points(method_debug)?;
            let scope_indices: Vec<usize> = (0..scopes.len())
                .filter(|&p| scopes[p].method.0 == rid)
                .collect();
            if sequence_points.is_empty() && scope_indices.is_empty() {
                continue;
            }

            let document = if method_debug.document.0 != 0 {
                documents
                    .get(method_debug.document.0 as usize - 1)
                    .map(|d| pdb.document(d))
                    .transpose()?
            } else {
                None
            };

            let mut guard = method.get_mut();
            let Some(body) = guard.body.as_mut() else {
                continue;
            };
            let offsets = body_il_offsets(body)?;
            let index_of = |offset: u32| {
                offsets
                    .iter()
                    .position(|&o| o == offset)
                    .ok_or(HaoError::BadImageFormat(
                        "PDB IL offset is not on an instruction boundary",
                    ))
            };

            let points = sequence_points
                .iter()
                .map(|p| {
                    Ok(SequencePoint {
                        instruction: index_of(p.il_offset)?,
                        span: p.span,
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
