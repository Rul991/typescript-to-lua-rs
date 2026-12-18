async function fetchScore(student: string, score: number): Promise<string> {
  const weighted = await Promise.resolve(score * 2);
  return `${student}: ${weighted}`;
}

function* fibonacci(limit: number): Generator<number> {
  let a = 0;
  let b = 1;
  for (let i = 0; i < limit; i++) {
    yield a;
    const next = a + b;
    a = b;
    b = next;
  }
}

async function main() {
  const results = await Promise.all([
    fetchScore("alice", 10),
    fetchScore("bob", 7),
  ]);
  for (const line of results) {
    console.log(line);
  }

  try {
    await Promise.reject("network down");
  } catch (error) {
    console.log(`caught: ${error}`);
  }
}

main();
console.log(`fibonacci: ${[...fibonacci(8)].join(", ")}`);
