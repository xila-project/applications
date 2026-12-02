# Task metrics records

`xila-task-metrics` defines the fixed-size executor and task records of the
`host.xila_task_metrics` WebAssembly import, and computes loads from two samples
of them. It has no dependencies, uses `no_std` and does not allocate.

Native applications fill `ExecutorRecord` from Core's
`task::Manager::sample_metrics`. Wasm guests use it through
`wasm::task_metrics`.

## Design decisions

- [0023. Give guests task metrics as fixed-size records](../../documentation/decisions/0023-task-metrics-as-fixed-size-records.md)
