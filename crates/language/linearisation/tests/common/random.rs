// Random process specifications that the linearisation accepts and the reference explorer
// explores: finite sorts, guarded and regular recursion, and the parallel operators only in `init`.

use rand::Rng;
use rand::RngExt;

/// The values of the enumerated sort `D`.
const VALUES: [&str; 3] = ["d1", "d2", "d3"];

/// The actions with an argument of sort `D`; `e` and `f` have no argument.
const DATA_ACTIONS: [&str; 4] = ["a", "b", "c", "g"];

/// Generates random process specifications, as mCRL2 text.
pub struct RandomSpecification<'a, R> {
    rng: &'a mut R,
    /// The number of processes `P0, P1, …`.
    processes: usize,
}

impl<'a, R: Rng> RandomSpecification<'a, R> {
    /// A generator that takes its choices from `rng`.
    pub fn new(rng: &'a mut R) -> Self {
        Self { rng, processes: 0 }
    }

    /// A random specification of up to three processes, each with one parameter `x: D`, whose
    /// `init` is a parallel composition of instances under `comm`, `allow`, `block`, `hide` and
    /// `rename`, or a single instance.
    ///
    /// The specifications are guarded, since every instance follows an action, and regular,
    /// since an instance only occurs as the tail of a summand.
    pub fn generate(&mut self) -> String {
        self.processes = self.rng.random_range(1..=3);
        let mut text = String::from("sort D = struct d1 | d2 | d3;\nact a, b, c, g: D; e, f;\nproc\n");
        for process in 0..self.processes {
            let body = self.body();
            text.push_str(&format!("  P{process}(x: D) = {body};\n"));
        }
        let init = self.init();
        text.push_str(&format!("init {init};\n"));
        text
    }

    /// A choice between one or two summands.
    fn body(&mut self) -> String {
        let summands: Vec<String> = (0..self.rng.random_range(1..=2)).map(|_| self.summand()).collect();
        summands.join(" + ")
    }

    /// A summand: an optional condition and sum, a sequence of steps, and a tail.
    fn summand(&mut self) -> String {
        let mut steps = self.steps();
        match self.rng.random_range(0..10) {
            // Successful termination.
            0 | 1 => {}
            2 => steps = format!("{steps} . delta"),
            _ => {
                let process = self.rng.random_range(0..self.processes);
                let argument = self.argument();
                steps = format!("{steps} . P{process}({argument})");
            }
        }
        let summand = match self.rng.random_range(0..6) {
            0 => format!("(x == {}) -> {steps}", self.value()),
            1 => format!("(x != {}) -> {steps} <> {}", self.value(), self.steps()),
            _ => steps,
        };
        if self.rng.random_bool(0.2) {
            format!("sum y: D . ({})", summand.replace("x)", "y)").replacen("(x ", "(y ", 1))
        } else {
            summand
        }
    }

    /// One or two steps, each an action, a multi-action, `tau`, or a choice between two actions,
    /// which becomes a fresh equation.
    fn steps(&mut self) -> String {
        let steps: Vec<String> = (0..self.rng.random_range(1..=2)).map(|_| self.step()).collect();
        steps.join(" . ")
    }

    fn step(&mut self) -> String {
        match self.rng.random_range(0..8) {
            0 => "tau".to_string(),
            // In brackets: `merc_syntax` parses `a | b . P + c -> q` as `a | (b . P + c -> q)`,
            // where mCRL2 parses `(a | b) . P + (c -> q)`.
            1 => format!("({} | {})", self.action(), self.action()),
            2 => format!("({} + {})", self.action(), self.action()),
            _ => self.action(),
        }
    }

    /// An action, with an argument when it has one.
    fn action(&mut self) -> String {
        if self.rng.random_bool(0.8) {
            let name = DATA_ACTIONS[self.rng.random_range(0..DATA_ACTIONS.len())];
            let argument = self.argument();
            format!("{name}({argument})")
        } else {
            ["e", "f"][self.rng.random_range(0..2)].to_string()
        }
    }

    /// An argument of sort `D`: the parameter `x` or a value.
    fn argument(&mut self) -> String {
        if self.rng.random_bool(0.5) {
            "x".to_string()
        } else {
            self.value().to_string()
        }
    }

    fn value(&mut self) -> &'static str {
        VALUES[self.rng.random_range(0..VALUES.len())]
    }

    /// The initial process: an instance, or usually two and sometimes three instances in
    /// parallel under operators.
    fn init(&mut self) -> String {
        if self.rng.random_bool(0.3) {
            return self.instance();
        }
        let count = if self.rng.random_bool(0.2) { 3 } else { 2 };
        let components: Vec<String> = (0..count).map(|_| self.instance()).collect();
        let mut term = components.join(" || ");
        if self.rng.random_bool(0.7) {
            term = format!("comm({{a | b -> c}}, {term})");
        }
        match self.rng.random_range(0..5) {
            0 => term = format!("allow({{c, g, e, a | e, f}}, {term})"),
            1 => term = format!("block({{a, b}}, {term})"),
            2 => term = format!("hide({{g}}, {term})"),
            3 => term = format!("rename({{e -> f}}, {term})"),
            _ => {}
        }
        term
    }

    /// An instance of a random process with a value as its argument.
    fn instance(&mut self) -> String {
        let process = self.rng.random_range(0..self.processes);
        format!("P{process}({})", self.value())
    }
}
