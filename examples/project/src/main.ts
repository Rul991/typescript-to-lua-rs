import { formatScore } from "@lib/format";
import { average } from "@lib/stats";

const scores = [8, 9.5, 7.5];
console.log(formatScore("Average", average(scores)));
console.log(`Scores: ${scores.join(", ")}`);
