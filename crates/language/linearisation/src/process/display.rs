use std::fmt;

use itertools::Itertools;
use merc_aterm::ATermString;
use merc_data::DataVariable;
use merc_lowering::Pretty;

use crate::Mcrl2ProcessSpecification;
use crate::MultiActionName;
use crate::ProcessEquation;
use crate::ProcessExpression;

/// Prints the process part of the specification in mCRL2 syntax, with every process expression
/// fully parenthesised. The data specification is left out.
///
/// Prints the specification in mCRL2 syntax.
impl fmt::Display for Mcrl2ProcessSpecification {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if !self.action_labels.is_empty() {
            writeln!(f, "act {};", self.action_labels.iter().format(", "))?;
        }
        if !self.global_variables.is_empty() {
            writeln!(f, "glob {};", Variables(&self.global_variables))?;
        }

        if !self.equations.is_empty() {
            writeln!(f, "proc")?;
            for equation in &self.equations {
                write!(f, "    {}", equation.name.value())?;
                if !equation.parameters.is_empty() {
                    write!(f, "({})", Variables(&equation.parameters))?;
                }
                writeln!(f, " = {};", Expression(&equation.body, &self.equations))?;
            }
        }

        writeln!(f, "init {};", Expression(&self.init, &self.equations))
    }
}

/// A process expression, printed fully parenthesised, with the equations that its instances name.
struct Expression<'a>(&'a ProcessExpression, &'a [ProcessEquation]);

impl fmt::Display for Expression<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let equations = self.1;
        let expr = |expr: &'_ ProcessExpression| Expression(expr, equations).to_string();
        let binary = |f: &mut fmt::Formatter<'_>, lhs, operator: &str, rhs| {
            write!(f, "({} {operator} {})", expr(lhs), expr(rhs))
        };

        match self.0 {
            ProcessExpression::Action(action) => write!(f, "{action}"),
            ProcessExpression::Instance(process, arguments) => {
                write!(f, "{}", equations[*process].name.value())?;
                if !arguments.is_empty() {
                    write!(f, "({})", arguments.iter().map(Pretty::from).format(", "))?;
                }
                Ok(())
            }
            ProcessExpression::Delta => write!(f, "delta"),
            ProcessExpression::Tau => write!(f, "tau"),
            ProcessExpression::Sum(variables, body) => {
                write!(f, "(sum {}. {})", Variables(variables), expr(body))
            }
            ProcessExpression::Choice(lhs, rhs) => binary(f, lhs, "+", rhs),
            ProcessExpression::Seq(lhs, rhs) => binary(f, lhs, ".", rhs),
            ProcessExpression::IfThen(condition, then) => {
                write!(f, "({} -> {})", Pretty::from(condition), expr(then))
            }
            ProcessExpression::IfThenElse(condition, then, else_) => {
                write!(f, "({} -> {} <> {})", Pretty::from(condition), expr(then), expr(else_))
            }
            ProcessExpression::Sync(lhs, rhs) => binary(f, lhs, "|", rhs),
            ProcessExpression::Merge(lhs, rhs) => binary(f, lhs, "||", rhs),
            ProcessExpression::LeftMerge(lhs, rhs) => binary(f, lhs, "||_", rhs),
            ProcessExpression::Allow(names, body) => {
                write!(f, "allow({{{}}}, {})", names.iter().format(", "), expr(body))
            }
            ProcessExpression::Block(names, body) => {
                write!(f, "block({{{}}}, {})", Names(names), expr(body))
            }
            ProcessExpression::Hide(names, body) => {
                write!(f, "hide({{{}}}, {})", Names(names), expr(body))
            }
            ProcessExpression::Rename(renames, body) => write!(
                f,
                "rename({{{}}}, {})",
                renames
                    .iter()
                    .format_with(", ", |r, f| f(&format_args!("{} -> {}", r.from.value(), r.to.value()))),
                expr(body)
            ),
            ProcessExpression::Comm(communications, body) => write!(
                f,
                "comm({{{}}}, {})",
                communications
                    .iter()
                    .format_with(", ", |c, f| f(&format_args!("{} -> {}", c.from, c.to.value()))),
                expr(body)
            ),
            ProcessExpression::At(body, time) => write!(f, "({} @ {})", expr(body), Pretty::from(time)),
            ProcessExpression::Until(lhs, rhs) => binary(f, lhs, "<<", rhs),
            ProcessExpression::Stochastic(variables, weight, body) => write!(
                f,
                "(dist {}[{}]. {})",
                Variables(variables),
                Pretty::from(weight),
                expr(body)
            ),
        }
    }
}

impl fmt::Display for MultiActionName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0.iter().map(ATermString::value).format(" | "))
    }
}

/// A list of action names `a, b`.
struct Names<'a>(&'a [ATermString]);

impl fmt::Display for Names<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0.iter().map(ATermString::value).format(", "))
    }
}

/// A list of variable declarations `x: S, y: T`.
struct Variables<'a>(&'a [DataVariable]);

impl fmt::Display for Variables<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}",
            self.0.iter().format_with(", ", |variable, f| f(&format_args!(
                "{}: {}",
                variable.name(),
                variable.sort()
            )))
        )
    }
}
