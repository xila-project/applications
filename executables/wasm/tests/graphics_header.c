#include "xila_graphics.h"

_Static_assert(XilaGraphicsEVENT_CLOSE_REQUESTED == 70, "window close event ABI");

int32_t read_task_metrics(XilaTaskMetricsSnapshotHeader *header,
                          XilaTaskMetricsExecutorRecord *executors,
                          XilaTaskMetricsTaskRecord *tasks) {
    return xila_task_metrics(header, executors, 1, tasks, 1);
}
