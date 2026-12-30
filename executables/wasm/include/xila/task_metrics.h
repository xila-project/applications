/* Generated from the host interface of Xila. Do not edit. */

#pragma once

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

/**
 * The load of an executor or a task that is busy for the whole window.
 */
#define XILA_TASK_METRICS_FULL_LOAD 1000

/**
 * [`ExecutorRecord::idle_nanoseconds`] of an executor whose platform does not
 * measure idle time.
 */
#define XILA_TASK_METRICS_IDLE_UNMEASURED UINT64_MAX

/**
 * [`TaskRecord::executor`] of a task with no executor identifier in the sample.
 */
#define XILA_TASK_METRICS_NO_EXECUTOR UINT64_MAX

/**
 * Host call status: the host wrote the records.
 */
#define XILA_TASK_METRICS_STATUS_SUCCESS 0

/**
 * Host call status: an output range is invalid or overlaps another one.
 */
#define XILA_TASK_METRICS_STATUS_INVALID_MEMORY 2

/**
 * Host call status: this system does not collect task metrics.
 */
#define XILA_TASK_METRICS_STATUS_UNAVAILABLE 3

/**
 * Host call status: a rate limit, contention or a full heap prevented a sample.
 * No output changed.
 */
#define XILA_TASK_METRICS_STATUS_BUSY 4

/**
 * Host call status: the host does not write the record version that the guest
 * asks for. No output changed.
 */
#define XILA_TASK_METRICS_STATUS_UNSUPPORTED_VERSION 5

/**
 * Maximum number of executor records the host writes per call.
 */
#define XILA_TASK_METRICS_EXECUTOR_RECORD_LIMIT 4

/**
 * Maximum number of task records the host writes per call.
 */
#define XILA_TASK_METRICS_TASK_RECORD_LIMIT 32

/**
 * Version of the snapshot header and record layouts.
 */
#define XILA_TASK_METRICS_RECORD_VERSION 1

/**
 * Description of one sample.
 */
typedef struct XilaTaskMetricsSnapshotHeader {
  /**
   * Clock value of the sample. Divide task differences by its differences.
   */
  uint64_t timestamp_nanoseconds;
  /**
   * Number of executors of the system. It can exceed the buffer capacity.
   */
  uint32_t executor_count;
  /**
   * Number of registered tasks. It can exceed the buffer capacity.
   * Zero reports that per-task records are withheld or there are no tasks.
   */
  uint32_t task_count;
  /**
   * Version of this header and the records. The current version is [`RECORD_VERSION`].
   */
  uint64_t record_version;
} XilaTaskMetricsSnapshotHeader;

/**
 * Cumulative counters of one executor.
 */
typedef struct XilaTaskMetricsExecutorRecord {
  /**
   * Opaque identifier stable while the executor appears in consecutive host samples.
   */
  uint64_t executor;
  /**
   * Time spent in task polls.
   */
  uint64_t busy_nanoseconds;
  /**
   * Time spent waiting for work, or [`IDLE_UNMEASURED`].
   */
  uint64_t idle_nanoseconds;
  /**
   * Clock value at which the host read these counters.
   */
  uint64_t timestamp_nanoseconds;
} XilaTaskMetricsExecutorRecord;

/**
 * Cumulative counters of one task.
 */
typedef struct XilaTaskMetricsTaskRecord {
  /**
   * Time spent in completed polls of the task.
   */
  uint64_t busy_nanoseconds;
  /**
   * Core task identifier. Pair it with the generation to identify one registration.
   */
  uint32_t identifier;
  /**
   * Reserved. The host writes zero.
   */
  uint32_t reserved;
  /**
   * Registration generation. It distinguishes registrations that reuse an identifier.
   */
  uint64_t generation;
  /**
   * [`ExecutorRecord::executor`] of the task, or [`NO_EXECUTOR`].
   */
  uint64_t executor;
} XilaTaskMetricsTaskRecord;

/*
 * Records use little-endian order. The three nonempty buffers must be
 * disjoint. The header counts all records. Each buffer receives the smallest
 * of its capacity, its count, and the corresponding host record limit.
 * A zero capacity permits a null pointer. On error all buffers are unchanged.
 * The header gives the record version. Without a trusted per-task grant, the
 * task count is zero and the task buffer is unchanged. The default minimum
 * interval is one second per guest. The board limits sampling attempts across
 * guests. A rate limit or contention returns XILA_TASK_METRICS_STATUS_BUSY.
 */
#ifdef __cplusplus
#define XILA_STATIC_ASSERT static_assert
#else
#define XILA_STATIC_ASSERT _Static_assert
#endif
XILA_STATIC_ASSERT(sizeof(XilaTaskMetricsSnapshotHeader) == 24, "metrics header size");
XILA_STATIC_ASSERT(offsetof(XilaTaskMetricsSnapshotHeader, timestamp_nanoseconds) == 0, "sample timestamp offset");
XILA_STATIC_ASSERT(offsetof(XilaTaskMetricsSnapshotHeader, executor_count) == 8, "executor count offset");
XILA_STATIC_ASSERT(offsetof(XilaTaskMetricsSnapshotHeader, task_count) == 12, "task count offset");
XILA_STATIC_ASSERT(offsetof(XilaTaskMetricsSnapshotHeader, record_version) == 16, "record version offset");

XILA_STATIC_ASSERT(sizeof(XilaTaskMetricsExecutorRecord) == 32, "executor record size");
XILA_STATIC_ASSERT(offsetof(XilaTaskMetricsExecutorRecord, executor) == 0, "executor identifier offset");
XILA_STATIC_ASSERT(offsetof(XilaTaskMetricsExecutorRecord, busy_nanoseconds) == 8, "executor busy time offset");
XILA_STATIC_ASSERT(offsetof(XilaTaskMetricsExecutorRecord, idle_nanoseconds) == 16, "executor idle time offset");
XILA_STATIC_ASSERT(offsetof(XilaTaskMetricsExecutorRecord, timestamp_nanoseconds) == 24, "executor timestamp offset");

XILA_STATIC_ASSERT(sizeof(XilaTaskMetricsTaskRecord) == 32, "task record size");
XILA_STATIC_ASSERT(offsetof(XilaTaskMetricsTaskRecord, busy_nanoseconds) == 0, "task busy time offset");
XILA_STATIC_ASSERT(offsetof(XilaTaskMetricsTaskRecord, identifier) == 8, "task identifier offset");
XILA_STATIC_ASSERT(offsetof(XilaTaskMetricsTaskRecord, reserved) == 12, "reserved field offset");
XILA_STATIC_ASSERT(offsetof(XilaTaskMetricsTaskRecord, generation) == 16, "task generation offset");
XILA_STATIC_ASSERT(offsetof(XilaTaskMetricsTaskRecord, executor) == 24, "task executor offset");
#undef XILA_STATIC_ASSERT

/* Pass XILA_TASK_METRICS_RECORD_VERSION to the call. A host that cannot write
 * this version returns XILA_TASK_METRICS_STATUS_UNSUPPORTED_VERSION. */
#if defined(__wasm__)
__attribute__((import_module("xila_v1"), import_name("task_metrics")))
#endif
int32_t xila_task_metrics(uint32_t record_version, XilaTaskMetricsSnapshotHeader *header,
                          XilaTaskMetricsExecutorRecord *executors, size_t executor_capacity,
                          XilaTaskMetricsTaskRecord *tasks, size_t task_capacity);
