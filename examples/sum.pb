fn sum(values: [int]) -> int {
    let mut total = 0
    for i in 0..len(values) {
        total += values[i]
    }
    return total
}

fn main() {
    let values = [1, 2, 3, 4, 5]
    print("total:")
    print(sum(values))
}
