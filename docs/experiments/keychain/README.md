# What another program can do to a Keychain item (2026-11-16)

For SEC-0062 to SEC-0064. Everything ran against keychain files made for the purpose in a
scratch directory (`security create-keychain -p … <dir>/tN.keychain-db`, deleted after);
the login keychain and the owner's items were not touched. `security create-keychain` does
not put the file on the search list (checked with `security list-keychains -d user` before
and after).

`kcprobe.c` is one program built twice, as `probeA` and `probeB`, so that they are two
programs to the Keychain (two ad hoc signatures, two `cdhash`es). It turns prompts off
(`SecKeychainSetUserInteractionAllowed(false)`), so a call that would ask fails instead.

```sh
clang -DWHO='"A"' -Wno-deprecated-declarations -framework Security -framework CoreFoundation \
  -o probeA kcprobe.c   # and again with "B"
security create-keychain -p test "$PWD/t.keychain-db"
./probeA create "$PWD/t.keychain-db" item
./probeB read   "$PWD/t.keychain-db" item     # -25293 errSecAuthFailed
./probeB update "$PWD/t.keychain-db" item     # 0: the secret is replaced
./probeA read   "$PWD/t.keychain-db" item     # "overwritten"
./probeB delete "$PWD/t.keychain-db" item     # -25244 "Invalid attempt to change the owner"
security delete-keychain "$PWD/t.keychain-db"
```

## Results

| What | Result |
|---|---|
| A makes an item (`SecItemAdd`, no access given) | access list: `decrypt` A only (by `cdhash`), `encrypt` any application, `change_acl` none |
| B reads A's item | refused, `errSecAuthFailed` (a prompt, with prompts on) |
| B reads A's item's attributes and access list | allowed, no prompt |
| B replaces A's item's secret (`SecItemUpdate` of `kSecValueData`) | **allowed, no prompt** |
| B replaces A's item's attributes (`kSecAttrGeneric`) | **allowed, no prompt** |
| The same after A made the item with `encrypt` limited to A (`SecAccessCreate`, `SecACLSetContents`) | **still allowed** |
| A tightens the access list of its existing item (`SecKeychainItemSetAccess`) | needs the keychain's password (`-128` with prompts off) |
| B deletes A's item | refused, `-25244` |
| An item made by `security add-generic-password` with `-A` | `decrypt` for any application |
| … without `-T` | `decrypt` for `/usr/bin/security` (`identifier "com.apple.security" and anchor apple`) |
| A program signed ad hoc with a `keychain-access-groups` entitlement, no profile | killed at launch (`Killed: 9`) |
| A program without it reading the data protection keychain | `errSecItemNotFound` (`-25300`) |

So the file keychain keeps an item's secret from other programs, but not its integrity:
another program of the same user can write a key of its own into edom's item. edom
reads the access list before the secret (no prompt) and refuses items that other programs
can read (SEC-0063), and checks the key against the jars (SEC-0064).
