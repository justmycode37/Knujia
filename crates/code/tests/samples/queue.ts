import { a, b as c } from './x';
import type D from "y";
/** Loads. More. */
export async function load<T>(x: string, y = 2): Promise<T> { return go(x); }
export const run = async (a: number) => { await load('x'); };
const LIMIT = 5, other = 3;
export default class Box extends Base<string> implements I {
  private size = 1;
  static #x: number;
  constructor(private a: string) { super(); }
  @dec() get area(): number { return this.size; }
  grow(by: number) { this.size += by; }
  go = () => 1;
}
export interface I { name: string; f(x: number): void }
export type U = 'a' | 'b';
enum E { A, B = 2 }
namespace N { export function inside() {} }
module.exports = { run };
export { run as default, load };
declare function ext(a: string): void;
function over(a: string): void;
function over(a: any) {}
