# Overview

A safe interface around the list decision diagram (LDD, or MDD) operations of
[Sylvan](https://github.com/trolando/sylvan), based on the `sylvan-sys` bindings.

Sylvan has process-global state: one table of nodes, one pool of Lace worker threads. This is
reflected in the interface. [`Sylvan::initialise`] starts the library once per process and returns a
token, and an [`Ldd`] can only be created from that token. An [`Ldd`] is a reference counted root,
so it protects its nodes from garbage collection for as long as it lives.

Every operation runs on a Lace worker, and takes its result under protection before any garbage
collection can run, so an [`Ldd`] is always valid and can be shared between threads.

This crate is a prototype to be used behind the `LddBackend` trait of `merc_symbolic`.
