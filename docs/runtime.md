# Entwurf: Runtime der nativen Ziele

Status: `lower_runtime_calls` (`zerok/src/backend/runtime.rs`), der NASM-Emitter und die Runtime in
`zkrt/` mit `zkrt_alloc`, `zkrt_len` und `zkrt_print` sind umgesetzt. Einen GC gibt es noch nicht.

## Aufrufe in die Runtime

Auf der ice machine ist `mk[]` ein eingebauter Befehl, auf einem nativen Ziel ein Aufruf der
Runtime. `lower_runtime_calls` schreibt vor der Registervergabe jedes `MemAlloc` in einen
gewöhnlichen `Call` um und benennt die Aufrufe der Builtins in ihre Runtime-Symbole um.
Aufrufkonvention, caller-saved Register und Spilling behandeln diese Calls wie jeden anderen:

```
R5: &i32 = mk[] R3                  R5: &i32 = call zkrt_alloc(4, R3, false)
R7: &&i32 = mk[] 4                  R7: &&i32 = call zkrt_alloc(8, 4, true)
G256: &intern = mk[] 3              R9: &intern = call zkrt_alloc(8, 3, false)
                                    G256: &intern = R9

R4: none = call ice_print(R3)       R4: none = call zkrt_print(R3)
R6: u64 = call ice_len(R5)          R6: u64 = call zkrt_len(R5)
```

- Das Ergebnis eines Calls ist immer ein R-Register. Ein Global wird danach per `Bind` beschrieben.
- Der IIC-Pfad (`Backend::Iic`) schreibt nichts um, für den `im` bleiben `mk[]`, `ice_print` und
  `ice_len` stehen.
- Alle Symbole der Runtime beginnen mit `zkrt_`. Das kann weder eine zk-Funktion (`zk_`) noch ein
  Label (`zkl_`) sein.
- Die Builtins liegen im Modul `zk` (`zk::print`, `zk::len`). Im IR heißen sie `ice_print` und
  `ice_len`, auf einem nativen Ziel stellt die Runtime sie als `zkrt_print` und `zkrt_len` bereit.

## `zkrt_alloc(element_size, element_count, holds_pointer)`

- Reserviert ein Objekt mit `element_count` Elementen zu je `element_size` Byte auf dem GC-Heap und
  gibt einen Pointer auf das erste Element zurück. `element_size` ist die Größe des
  Elementtyps (`Kind::byte_size`).
- `holds_pointer` (`bool`) sagt dem GC, ob die Elemente Pointer auf den Heap sind. Alle
  Elemente eines Objekts haben denselben `Kind`, die Information gehört also zum ganzen Objekt
  („ein Objekt, ein Typ“, wie bei den Spill-Slots). Der Compiler bestimmt sie aus dem Kind des
  Ergebnisses: `&T` hat Pointer-Elemente genau dann, wenn `T::is_heap_ref()`.
- Die Runtime-Daten einer Funktion (`&intern`) haben keine Pointer-Elemente. Sobald dort Captures
  liegen, muss das neu entschieden werden.
- Der Speicher wird genullt. Während ein Vektor gefüllt wird, kann der Default-Wert selbst
  allozieren und damit den GC auslösen. Der GC darf dabei keinen Müll aus noch nicht
  beschriebenen Pointer-Elementen lesen.

## Layout eines Objekts

```
[p-16]       Flags (u32): Pointer-Elemente, GC-Mark-Bit
[p-12]       Elementgröße in Byte (u32)
[p-8]        Länge (Anzahl der Elemente, u64)
[p]          Element 0                                   <- p
[p+8]        Element 1
...
```

- Jedes Element belegt so viele Byte wie sein Typ: `i32`, `u32`, `f32`, `char` und `bool` 4 Byte,
  `i64`, `u64`, `f64` und Referenzen 8 Byte. Ein `[char]` mit 10 Einträgen belegt also
  `10*4 + 16` Byte. `MemRead`/`MemWrite` adressieren `[base + size*idx]`.
- `zkrt_len` liest `[p-8]`, `zkrt_print` erwartet einen `[char]` in diesem Layout.
