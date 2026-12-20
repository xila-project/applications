# Calculator

Calculator evaluates arithmetic and scientific expressions that you enter on a
touch keypad. It is a Xila WebAssembly application, built for `wasm32-wasip1`
and bundled in the native and browser demonstrations.

![Calculator with the scientific and basic keypads after sqrt(144)+7*3 = 33](screenshots/main.png)

## Use

Type an expression with the keys, then press **=**. An operator key after a
result continues from the result. A digit, function or constant key starts a
new expression. In a wide window, the previous expression stays above the
result. **Clear** (**C** on the compact function keypad) clears the
expression, and the backspace key removes the last character.

- Operators: `+`, `-`, `*`, `/`, `^` (power), `mod` and `%` (percentage).
- Functions: `sin`, `cos`, `tan`, `sinh`, `cosh`, `tanh`, `ln`, `log`
  (base 10), `sqrt`, `x^2`, `x^3`, `10^x`, `x!`, `1/x` and `|x|`.
- Constants: `pi` and `e`. The `rand` key inserts a random number from 0
  (included) to 1 (excluded).

A number next to a parenthesis or a function multiplies it, so `2(3)` gives 6.
The **DEG** switch selects degrees for `sin`, `cos` and `tan`. The calculator
starts in radians.

Wide windows show the function keypad and the digit keypad side by side.
Compact windows show one keypad at a time: **fn** opens the functions and
**123** goes back to the digits.

## Results

The calculator does not use floating-point numbers. It keeps rational results
as exact fractions: `0.1 + 0.2` gives `3/10` and `1/3 + 1/6` gives `1/2`.
Irrational results, such as `sqrt(2)`, are decimal numbers with 14 significant
digits. An error, such as a division by zero, shows a message with the
position of the problem in the expression.

## Build and test

```sh
cargo test --locked -p xila-calculator
mise run build:applications
```

The signed package identifier is `dev.xila.calculator`. For a development
launch, put the guest at `/applications/executables/calculator` and run
`/applications/executables/wasm --developer-mode /applications/executables/calculator`.
