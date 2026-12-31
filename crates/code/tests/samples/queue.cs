using System;
namespace A.B {
/// <summary>Holds jobs. More.</summary>
[Serializable]
public class Queue<T> : Base { 
  private const int Max = 3; public int Size { get; set; }
  public Queue(int a) {}
  public T Next(int wait) => items[0];
  enum Mode { A, B }
  delegate void Cb(int a);
}
interface IRun { void Go(int a); }
record P(int X);
struct S {}
}
