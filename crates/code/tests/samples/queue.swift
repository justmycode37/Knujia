import Foundation
/// Holds jobs. More.
@MainActor public final class Queue<T>: Base, Run {
  private var items: [T] = []
  static let max = 3
  init(a: Int) {}
  func next(_ wait: Int, for x: Int = 1) async throws -> T? { return items.go(1) }
  enum Mode: String { case fast, slow(by: Int) }
  subscript(i: Int) -> T { items[i] }
}
struct S { var x: Int { 1 } }
protocol Run { func go(); var y: Int { get } }
extension Queue: Codable { func more() {} }
typealias A = Int
let top = 1
func main() {}
actor Act {}
