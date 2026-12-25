/*
 * Records use little-endian order. The three nonempty buffers must be
 * disjoint. The header counts all records. Each buffer receives the smallest
 * of its capacity, its count, and the corresponding host record limit.
 * A zero capacity permits a null pointer. On error all buffers are unchanged.
 * The header gives the record version. Without a trusted per-task grant, the
 * task count is zero and the task buffer is unchanged. The default minimum
 * interval is one second per guest. The board limits sampling attempts across
 * guests. A rate limit or contention returns STATUS_BUSY.
 */
_Static_assert(sizeof(XilaTaskMetricsSnapshotHeader) == 24, "metrics header size");
_Static_assert(offsetof(XilaTaskMetricsSnapshotHeader, timestamp_nanoseconds) == 0, "sample timestamp offset");
_Static_assert(offsetof(XilaTaskMetricsSnapshotHeader, executor_count) == 8, "executor count offset");
_Static_assert(offsetof(XilaTaskMetricsSnapshotHeader, task_count) == 12, "task count offset");
_Static_assert(offsetof(XilaTaskMetricsSnapshotHeader, record_version) == 16, "record version offset");

_Static_assert(sizeof(XilaTaskMetricsExecutorRecord) == 32, "executor record size");
_Static_assert(offsetof(XilaTaskMetricsExecutorRecord, executor) == 0, "executor identifier offset");
_Static_assert(offsetof(XilaTaskMetricsExecutorRecord, busy_nanoseconds) == 8, "executor busy time offset");
_Static_assert(offsetof(XilaTaskMetricsExecutorRecord, idle_nanoseconds) == 16, "executor idle time offset");
_Static_assert(offsetof(XilaTaskMetricsExecutorRecord, timestamp_nanoseconds) == 24, "executor timestamp offset");

_Static_assert(sizeof(XilaTaskMetricsTaskRecord) == 32, "task record size");
_Static_assert(offsetof(XilaTaskMetricsTaskRecord, busy_nanoseconds) == 0, "task busy time offset");
_Static_assert(offsetof(XilaTaskMetricsTaskRecord, identifier) == 8, "task identifier offset");
_Static_assert(offsetof(XilaTaskMetricsTaskRecord, reserved) == 12, "reserved field offset");
_Static_assert(offsetof(XilaTaskMetricsTaskRecord, generation) == 16, "task generation offset");
_Static_assert(offsetof(XilaTaskMetricsTaskRecord, executor) == 24, "task executor offset");

/* The record version of this header. Pass it to the call. A host that cannot
 * write this version returns STATUS_UNSUPPORTED_VERSION (5). */
#define XILA_TASK_METRICS_RECORD_VERSION 1

#if defined(__wasm__)
__attribute__((import_module("xila_v1"), import_name("task_metrics")))
#endif
int32_t xila_task_metrics(uint32_t record_version, XilaTaskMetricsSnapshotHeader *header,
                          XilaTaskMetricsExecutorRecord *executors, size_t executor_capacity,
                          XilaTaskMetricsTaskRecord *tasks, size_t task_capacity);
