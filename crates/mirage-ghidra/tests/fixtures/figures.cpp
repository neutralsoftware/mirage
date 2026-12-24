// Classes with virtual functions, and a function that uses them. Built without debug information.
struct Shape {
    virtual double area() const = 0;
    virtual const char *name() const { return "shape"; }
};

struct Circle : Shape {
    double radius;
    explicit Circle(double radius) : radius(radius) {}
    double area() const override;
    const char *name() const override { return "circle"; }
};

struct Canvas {
    Shape *shapes[8];
    int count;
    double scale;
    double total() const;
    bool add(Shape *shape);
};

double Circle::area() const { return 3.14159 * radius * radius; }

double Canvas::total() const {
    double sum = 0;
    for (int i = 0; i < count; i++) sum += shapes[i]->area();
    return sum * scale;
}

bool Canvas::add(Shape *shape) {
    if (count == 8 || !shape->name()) return false;
    shapes[count++] = shape;
    return true;
}
