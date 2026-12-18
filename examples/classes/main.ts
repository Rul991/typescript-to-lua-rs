class Shape {
  constructor(public readonly name: string) {}

  area(): number {
    return 0;
  }

  describe(): string {
    return `${this.name}: area ${this.area()}`;
  }
}

class Circle extends Shape {
  #radius: number;

  constructor(radius: number) {
    super("circle");
    this.#radius = radius;
  }

  area(): number {
    return 3 * this.#radius * this.#radius;
  }

  get diameter(): number {
    return this.#radius * 2;
  }
}

class Square extends Shape {
  static count = 0;

  constructor(public side: number) {
    super("square");
    Square.count++;
  }

  area(): number {
    return this.side * this.side;
  }
}

const shapes: Shape[] = [new Circle(2), new Square(3), new Square(4)];
for (const shape of shapes) {
  console.log(shape.describe());
}
console.log(`diameter: ${(shapes[0] as Circle).diameter}`);
console.log(`squares: ${Square.count}`);
