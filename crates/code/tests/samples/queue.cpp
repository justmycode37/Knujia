#include <vector>
#define MAX(a) 3
/// Holds. More.
namespace app {
template <typename T> class Queue : public Base { public: Queue(int a); ~Queue(); int next(int wait) const { return 1; } T *items; bool operator==(const Queue& o); };
struct P { int x; };
enum class Mode { A, B };
}
int Queue::next(int wait) { return go(wait); }
static const int LIMIT = 3;
char *name(void);
using V = std::vector<int>;
