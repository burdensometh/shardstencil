# Wire-tampering demonstrations

These standalone scripts are verification aids, not part of the Rust crate.
Run them with an isolated interpreter (the working tree contains untrusted
data, so Python is invoked with `-I`) and pass archive paths as arguments:

```sh
python3 -I tools/tamper_legacy.py old.ssw tampered.ssw --group 12 --new-places 7
python3 -I tools/tamper_ssw3.py   new.ssw tampered.ssw --group 12 --new-places 9
```

* `tamper_legacy.py` reproduces the historical gap: an SSW1 group's shared
  decimal places move to another legal value while every CRC stays valid, so
  structural checks pass although the measurement magnitude silently shifts.
* `tamper_ssw3.py` performs the equivalent rewrite against SSW3, additionally
  refreshing the body, directory and file-header CRCs. Only the independent
  calibration seal in the directory entry goes stale, and the reader rejects
  and isolates the affected group.
