package a.b;
import java.util.List;
/** Holds jobs. More. */
@Entity
public class Queue<T> extends Base implements Run {
  private static final int MAX = 3;
  public Queue(int a) { super(a); }
  /** Next. */
  @Override public T next(int wait) throws E { return items.get(0); }
  interface In { void go(); }
  enum Mode { FAST, SLOW(1); int x; Mode(int a) {} }
  record P(int x, int y) {}
}
