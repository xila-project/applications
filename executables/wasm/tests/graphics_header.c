#include <xila/graphics.h>
#include <xila/task_metrics.h>

_Static_assert(XILA_GRAPHICS_EVENT_CLOSE_REQUESTED == 82, "window close event ABI");
_Static_assert(sizeof(XilaGraphicsAbiInformation) == 16, "graphics ABI information size");
_Static_assert(sizeof(XilaGraphicsEventRecord) == 32, "graphics event record size");
_Static_assert(sizeof(XilaGraphicsObjectHandle) == 4, "graphics handle size");

int32_t read_task_metrics(XilaTaskMetricsSnapshotHeader *header,
                          XilaTaskMetricsExecutorRecord *executors,
                          XilaTaskMetricsTaskRecord *tasks) {
    return xila_task_metrics(XILA_TASK_METRICS_RECORD_VERSION, header, executors, 1, tasks, 1);
}
