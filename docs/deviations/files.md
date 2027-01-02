# File names

Benilla runs on several platforms, so a file name takes `/` and `\` alike wherever it is looked
up. 12340 takes both only where the name reaches the archives or Windows:

| Where the name goes | 12340 | benilla |
|---|---|---|
| The loose-file index (an open that allows the disk) | keys hold `\` from the folder walk, and the lookup keeps a `/` as it is (`0x430600` -> `0x425da0`, upper-casing a-z only, `0x88b68d`), so a `/` name misses the disk copy | takes `/` for `\` |
| The archives, after a miss | fall through with the disk bits cleared (`0x424a8f` -> `0x460ea0`; `0x45fa9b` skips the disk); the name hash folds `/` to `\` (`0x42c28b`-`0x42c28f`), so the archives' copy answers | the same |
| An absolute name (`\\…` or `X:…`) | skips the index; the install folder answers it with the whole name glued on, then with the part after the last `\`, then below `Data\` and the locale folder (`0x421d4d`-`0x421ee3`), then the archives (`0x4247c9`-`0x4247dc` -> `0x421cc0`, `0x421f10`). Only `\\` counts as a network name | `//`, `\/` and `/\` count as `\\` too, and the last part is the one after the last `\` or `/`. A name with one leading separator, such as `/home/…`, is no absolute name in either, and the index holds no key that starts with one, so the archives answer it |
| A `..` part in an absolute name | glued on unchecked (`0x421cc0` -> `0x433650` -> `GetFileAttributesExA`), so Windows folds `<install>\C:\..\..\x` to a file outside the install | finds nothing on disk, so no name from an addon leaves the install folder; the archives answer it. Only a part that is `..` as written: Windows reads `.` and `..` before it trims trailing dots and spaces and keeps three dots or more as a name, so `.. `, `...` and ` ..` are plain names, as in 12340. A security deviation, the same on every platform |
