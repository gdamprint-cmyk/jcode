use super::*;

pub async fn run_memory_command(cmd: MemorySubcommand) -> Result<()> {
    run_memory_command_for_dir(cmd, std::env::current_dir().ok()).await
}

pub(super) async fn run_memory_command_for_dir(
    cmd: MemorySubcommand,
    project_dir: Option<std::path::PathBuf>,
) -> Result<()> {
    use memory::{MemoryEntry, MemoryManager};

    let project_dir = project_dir.filter(|dir| !dir.as_os_str().is_empty());
    // Match agent-side memory resolution: project memory is available only when
    // the caller supplied a concrete working directory.
    let manager = match project_dir.as_ref() {
        Some(dir) => MemoryManager::new().with_project_dir(dir),
        _ => MemoryManager::new(),
    };

    match cmd {
        MemorySubcommand::History {
            query,
            refresh,
            since,
            until,
            session,
            limit,
            json,
        } => {
            use crate::owner_history as history;
            anyhow::ensure!(
                crate::config::config().features.memory,
                "Memory is disabled"
            );
            let home = crate::storage::jcode_dir()?;
            let stats = if refresh {
                Some(history::refresh(&home)?)
            } else {
                None
            };
            if let Some(q) = query {
                let hits = history::search(
                    &home,
                    &q,
                    &history::Filter {
                        since,
                        until,
                        session: session.as_deref(),
                        exclude: None,
                    },
                    limit,
                )?;
                if json {
                    println!("{}", serde_json::to_string(&hits)?);
                } else {
                    if hits.is_empty() {
                        println!("Нет совпадений в доступных репликах владельца.");
                    }
                    for h in hits {
                        println!("{}  {}  {}\n  {}", h.date, h.session, h.message, h.excerpt);
                    }
                }
            } else {
                let stats = match stats {
                    Some(s) => s,
                    None => history::counts(&home)?,
                };
                if json {
                    println!("{}", serde_json::to_string(&stats)?);
                } else {
                    println!(
                        "Сессий с репликами {} · реплик {} · без изменений {} · удалено {} · ошибок {}",
                        stats.sessions, stats.indexed, stats.unchanged, stats.removed, stats.errors
                    );
                }
            }
        }
        MemorySubcommand::Context { query } => {
            if let Some(snapshot) = crate::tool::owner_context_for_query(query.as_deref()) {
                println!("{}", snapshot.trim());
            } else {
                println!("No local context enabled for direct owner turns.");
            }
        }
        MemorySubcommand::List { scope, tag } => {
            let mut all_memories: Vec<MemoryEntry> = Vec::new();

            if (scope == "all" || scope == "project")
                && let Ok(graph) = manager.load_project_graph()
            {
                all_memories.extend(graph.all_memories().cloned());
            }
            if (scope == "all" || scope == "global")
                && let Ok(graph) = manager.load_global_graph()
            {
                all_memories.extend(graph.all_memories().cloned());
            }

            if let Some(tag_filter) = tag {
                all_memories.retain(|m| m.tags.contains(&tag_filter));
            }

            all_memories.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));

            if all_memories.is_empty() {
                println!("No memories found.");
            } else {
                println!("Found {} memories:\n", all_memories.len());
                for entry in &all_memories {
                    let tags_str = if entry.tags.is_empty() {
                        String::new()
                    } else {
                        format!(" [{}]", entry.tags.join(", "))
                    };
                    let conf = entry.effective_confidence();
                    println!(
                        "- [{}] {}{}\n  id: {} (conf: {:.0}%, accessed: {}x)",
                        entry.category,
                        entry.content,
                        tags_str,
                        entry.id,
                        conf * 100.0,
                        entry.access_count
                    );
                    println!();
                }
            }
        }

        MemorySubcommand::Search { query, semantic } => {
            if semantic {
                // MEASURED 2026-11-12: the Jev semantic selector was removed with
                // the Jev backend (4950764e1). The local graph's semantic scan is
                // now the only relevance path, so `--semantic` runs it directly
                // instead of a remote decision that no longer exists.
                match manager.search_scoped(&query, memory::MemoryScope::All) {
                    Ok(results) => {
                        if results.is_empty() {
                            println!("No memories found matching '{}'", query);
                        } else {
                            println!(
                                "Found {} memories matching '{}' (local graph relevance):\n",
                                results.len(),
                                query
                            );
                            for entry in results {
                                let tags_str = if entry.tags.is_empty() {
                                    String::new()
                                } else {
                                    format!(" [{}]", entry.tags.join(", "))
                                };
                                let conf = entry.effective_confidence();
                                println!(
                                    "- [{}] {}{}\n  id: {} (conf: {:.0}%)",
                                    entry.category,
                                    entry.content,
                                    tags_str,
                                    entry.id,
                                    conf * 100.0
                                );
                                println!();
                            }
                        }
                    }
                    Err(e) => {
                        // A store or transport failure is not an empty result and
                        // must give scripts a nonzero exit status.
                        return Err(e.context("local memory search failed"));
                    }
                }
            } else {
                match manager.search(&query) {
                    Ok(results) => {
                        if results.is_empty() {
                            println!("No memories found matching '{}'", query);
                        } else {
                            println!(
                                "Found {} memories matching '{}' (keyword):\n",
                                results.len(),
                                query
                            );
                            for entry in results {
                                let tags_str = if entry.tags.is_empty() {
                                    String::new()
                                } else {
                                    format!(" [{}]", entry.tags.join(", "))
                                };
                                println!(
                                    "- [{}] {}{}\n  id: {}",
                                    entry.category, entry.content, tags_str, entry.id
                                );
                                println!();
                            }
                        }
                    }
                    Err(e) => {
                        eprintln!("Search failed: {}", e);
                    }
                }
            }
        }

        MemorySubcommand::Export { output, scope } => {
            let mut all_memories: Vec<memory::MemoryEntry> = Vec::new();

            if (scope == "all" || scope == "project")
                && let Ok(graph) = manager.load_project_graph()
            {
                all_memories.extend(graph.all_memories().cloned());
            }
            if (scope == "all" || scope == "global")
                && let Ok(graph) = manager.load_global_graph()
            {
                all_memories.extend(graph.all_memories().cloned());
            }

            let json = serde_json::to_string_pretty(&all_memories)?;
            std::fs::write(&output, json)?;
            println!("Exported {} memories to {}", all_memories.len(), output);
        }

        MemorySubcommand::Import {
            input,
            scope,
            overwrite,
        } => {
            if scope != "global" && project_dir.is_none() {
                anyhow::bail!("cannot import project memories without a project directory");
            }
            let content = std::fs::read_to_string(&input)?;
            let memories: Vec<memory::MemoryEntry> = serde_json::from_str(&content)?;

            // Memory write gate (opt-in, default off). `import` writes many
            // entries in one command, so it is gated as a BATCH: one permission
            // request for the whole import, and nothing is written until the
            // user approves it. The request id is deterministic, so repeating
            // the identical import after the approval goes through.
            //
            // reference: crates/jcode-app-core/src/tool/memory_write_gate.rs
            //   (evaluate_memory_write_batch, the batch entry point of the same
            //   gate that covers the agent's `remember` tool call)
            // The gate keys the batch by its CONTENT, not by a session: an import
            // runs in its own process and the approval comes from ANOTHER process,
            // so a per-process key could never be matched.
            match crate::tool::memory_write_gate::evaluate_memory_write_batch(
                scope.as_str(),
                &memories,
            ) {
                crate::tool::memory_write_gate::GateOutcome::Allowed => {}
                crate::tool::memory_write_gate::GateOutcome::Pending { request_id, reason } => {
                    println!("{reason}");
                    println!(
                        "Nothing was imported. Re-run the same command after approving \
                         request {request_id}."
                    );
                    return Ok(());
                }
                crate::tool::memory_write_gate::GateOutcome::Rejected { reason } => {
                    anyhow::bail!("memory import rejected by the user: {reason}");
                }
            }

            let mut imported = 0;
            let mut skipped = 0;

            for entry in memories {
                let entry_id = entry.id.clone();
                let result = if scope == "global" {
                    if !overwrite
                        && let Ok(graph) = manager.load_global_graph()
                        && graph.get_memory(&entry.id).is_some()
                    {
                        skipped += 1;
                        continue;
                    }
                    manager.remember_global(entry)
                } else {
                    if !overwrite
                        && let Ok(graph) = manager.load_project_graph()
                        && graph.get_memory(&entry.id).is_some()
                    {
                        skipped += 1;
                        continue;
                    }
                    manager.remember_project(entry)
                };

                result.map_err(|error| {
                    anyhow::anyhow!(
                        "failed to durably import memory {entry_id} into {scope} scope: {error}"
                    )
                })?;
                imported += 1;
            }

            println!("Imported {} memories ({} skipped)", imported, skipped);
        }

        MemorySubcommand::Stats => {
            let mut project_count = 0;
            let mut global_count = 0;
            let mut total_tags = std::collections::HashSet::new();
            let mut categories: std::collections::HashMap<String, usize> =
                std::collections::HashMap::new();

            if let Ok(graph) = manager.load_project_graph() {
                project_count = graph.memory_count();
                for entry in graph.all_memories() {
                    for tag in &entry.tags {
                        total_tags.insert(tag.clone());
                    }
                    *categories.entry(entry.category.to_string()).or_default() += 1;
                }
            }

            if let Ok(graph) = manager.load_global_graph() {
                global_count = graph.memory_count();
                for entry in graph.all_memories() {
                    for tag in &entry.tags {
                        total_tags.insert(tag.clone());
                    }
                    *categories.entry(entry.category.to_string()).or_default() += 1;
                }
            }

            println!("Memory Statistics:");
            println!("  Project memories: {}", project_count);
            println!("  Global memories:  {}", global_count);
            println!("  Total:            {}", project_count + global_count);
            println!("  Unique tags:      {}", total_tags.len());
            println!("\nBy category:");
            for (cat, count) in &categories {
                println!("  {}: {}", cat, count);
            }
        }

        MemorySubcommand::ClearTest => {
            let test_dir = storage::jcode_dir()?.join("memory").join("test");
            if test_dir.exists() {
                let count = std::fs::read_dir(&test_dir)?.count();
                std::fs::remove_dir_all(&test_dir)?;
                println!("Cleared test memory storage ({} files)", count);
            } else {
                println!("Test memory storage is already empty");
            }
        }
    }

    Ok(())
}
