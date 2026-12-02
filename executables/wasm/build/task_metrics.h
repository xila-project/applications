/*
 * Records use little-endian order. The three nonempty buffers must be
 * disjoint. The header counts all records. Each buffer receives the smallest
 * of its capacity, its count, and the corresponding host record limit.
 * A zero capacity permits a null pointer. On error all buffers are unchanged.
 * The host shares samples younger than 50 ms across guests.
 */
_Static_assert(sizeof(XilaTaskMetricsSnapshotHeader) == 16, "metrics header size");
_Static_assert(offsetof(XilaTaskMetricsSnapshotHeader, timestamp_nanoseconds) == 0, "sample timestamp offset");
_Static_assert(offsetof(XilaTaskMetricsSnapshotHeader, executor_count) == 8, "executor count offset");
_Static_assert(offsetof(XilaTaskMetricsSnapshotHeader, task_count) == 12, "task count offset");

_Static_assert(sizeof(XilaTaskMetricsExecutorRecord) == 32, "executor record size");
_Static_assert(offsetof(XilaTaskMetricsExecutorRecord, executor) == 0, "executor identifier offset");
_Static_assert(offsetof(XilaTaskMetricsExecutorRecord, busy_nanoseconds) == 8, "executor busy time offset");
_Static_assert(offsetof(XilaTaskMetricsExecutorRecord, idle_nanoseconds) == 16, "executor idle time offset");
_Static_assert(offsetof(XilaTaskMetricsExecutorRecord, timestamp_nanoseconds) == 24, "executor timestamp offset");

_Static_assert(sizeof(XilaTaskMetricsTaskRecord) == 24, "task record size");
_Static_assert(offsetof(XilaTaskMetricsTaskRecord, busy_nanoseconds) == 0, "task busy time offset");
_Static_assert(offsetof(XilaTaskMetricsTaskRecord, identifier) == 8, "task identifier offset");
_Static_assert(offsetof(XilaTaskMetricsTaskRecord, generation) == 12, "task generation offset");
_Static_assert(offsetof(XilaTaskMetricsTaskRecord, executor) == 16, "task executor offset");

#if defined(__wasm__)
__attribute__((import_module("host"), import_name("xila_task_metrics")))
#endif
int32_t xila_task_metrics(XilaTaskMetricsSnapshotHeader *header,
                          XilaTaskMetricsExecutorRecord *executors, size_t executor_capacity,
                          XilaTaskMetricsTaskRecord *tasks, size_t task_capacity);
