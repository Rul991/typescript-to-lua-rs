import { add, multiply } from "./arithmetic";
import { average } from "./stats";

const nums = [2, 4, 6];
console.log(`sum: ${add(nums[0], nums[1]) + nums[2]}`);
console.log(`product: ${multiply(nums[0], nums[2])}`);
console.log(`average: ${average(nums)}`);
