# Overview

A safe interface around the list decision diagram (LDD, or MDD) and binary decision diagram (BDD) operations of
[Sylvan](https://github.com/trolando/sylvan), based on the `sylvan-sys` bindings.

Sylvan has process-global state: one table of nodes, one pool of Lace worker threads. This is
reflected in the interface. [`Sylvan::initialise`] returns a handle to the one instance, and starts
the library when it is not running, and an [`Ldd`] can only be created from a handle. An [`Ldd`] is a
reference counted root, so it protects its nodes from garbage collection for as long as it lives.

When the last handle is dropped and no [`Ldd`] is alive anymore, Sylvan is stopped and the Lace
worker threads are joined, so that their thread-local state is destroyed before the process exits.
Libraries such as the term pool of mCRL2 rely on that. A later [`Sylvan::initialise`] starts Sylvan
again.

Every operation runs on a Lace worker, and takes its result under protection before any garbage
collection can run, so an [`Ldd`] is always valid and can be shared between threads.

This crate is a prototype to be used behind the `LddBackend` trait of `merc_symbolic`.
