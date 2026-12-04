# Overview

This crate implements the transformations that remove or replace the parameters of a
parameterised equation system once, for every kind of system: a linear process (LPS), a
parameterised Boolean equation system (PBES) and a parameterised real equation system (PRES).

A kind of system implements [ParameterisedSystem], which presents every equation as the data
expressions it observes and the instantiations of equations it contains, each with the guards
and bound variables on its path. The transformations are:

- [instantiate_global_variables], which replaces every global variable by a representative of
  its sort.
