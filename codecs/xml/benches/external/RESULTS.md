# External XML measurements

Use the [runner and interpretation guide](README.md) to reproduce the
comparison. Times are per document. An endpoint can also spend time in
transport, dispatch, application logic and queues.

## Why warmup matters

The initial run at `2955a771` recorded five fresh processes per case, with
500 warmups for one row, 60 for 1,024 and 20 for larger inputs. It exposed
a measurement problem that a percentile alone would have missed.

* For one-row JAXB report and SOAP reads, **all ten processes** hit their
  longest call at measured sample 4,876. Report p99 was 32.5 µs while the
  maximum was **2.011 seconds**. With `-Xbatch` a diagnostic repeat logged
  38 JIT compilation entries and no GC entries during the approximate
  1.916-second report delay. A separate uninstrumented run with background
  compilation had a 6.45 ms peak and a 16.33 µs median. Both short-warmup
  runs still mixed runtime startup and steady work.
* Keeping synchronous compilation and increasing warmup to 30,000 reduced
  the single repeat's maximum to 32.9 µs for report reads and 23.7 µs for
  SOAP reads. Report p99 was 2.76 µs. A 20,000-warmup .NET diagnostic also
  reduced one-row report read p99 from 9.08 µs in the first short-warmup
  process to 3.05 µs. The runner now uses the same longer warmup per size
  for all peers. This targets long-lived workers. Measure startup separately
  for short-lived clients.
* On the 20,000-row report, the first RSL closed-model process had a
  13.09 ms median. The next four were 7.74–8.12 ms. The input was identical.
  The initial run had no sibling CPU accounting, so the cause is unknown.
  The new process counters help identify noisy runs. They cannot assign
  a cause to an individual slow call.
* All 52 of 1,000 .NET report reads at least twice their median overlapped
  collections. The worst took 44.41 ms with a 22.40 ms pause delta.
  Increasing warmup does not remove ordinary garbage collection.

All observations, including the stalls above, contributed to the initial
statistics. The longer-warmup run is a separate experiment.
