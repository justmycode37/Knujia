"""Doc of module."""
import os
from a.b import c, d as e
MAX = 3
x: int = 4
@dataclass
class Box(Base):
    """Holds things. Really."""
    size: int = 1
    def grow(self, by: int = 1) -> int:
        """Makes it bigger."""
        return self.size + by
    @property
    async def area(self): return go(1)
def top(a, *b, **c):
    def inner(): pass
if __name__ == "__main__":
    top()
