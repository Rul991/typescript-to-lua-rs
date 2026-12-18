const numbers = [1, 2, 3, 4, 5, 6];

const evens = numbers.filter((n) => n % 2 === 0);
const squares = evens.map((n) => n * n);
const sum = squares.reduce((total, n) => total + n, 0);

console.log(`evens: ${evens.join(", ")}`);
console.log(`squares: ${squares.join(", ")}`);
console.log(`sum: ${sum}`);

const scores = new Map<string, number>([
  ["alice", 10],
  ["bob", 7],
]);
scores.set("carol", 12);
console.log(`bob: ${scores.get("bob")}, size: ${scores.size}`);

const unique = new Set([1, 2, 2, 3, 3, 3]);
console.log(`unique: ${[...unique].join(", ")}`);

const user: { name: string; address?: { city: string } } = { name: "Ada" };
console.log(`city: ${user.address?.city ?? "unknown"}`);
