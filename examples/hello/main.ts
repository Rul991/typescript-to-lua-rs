function greet(name: string): string {
  return `Hello, ${name}!`;
}

const languages = ["Lua", "TypeScript", "Rust"];
for (const lang of languages) {
  console.log(greet(lang));
}

const lengths = languages.map((lang) => lang.length);
console.log(`Name lengths: ${lengths.join(", ")}`);
