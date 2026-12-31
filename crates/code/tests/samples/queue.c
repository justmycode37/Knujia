#include "a.h"
#define MAX 3
/* Holds jobs. More. */
struct queue { int max; };
typedef struct { int x; } point_t;
typedef int (*cb)(int);
enum mode { A, B };
static int *next(struct queue *q, int wait) { return go(q->max); }
int count = 0;
void f(void);
