# Entwurf: Runtime der nativen Ziele

Status: Nur `lower_runtime_calls` ist umgesetzt (`zerok/src/backend/runtime.rs`). Die Runtime selbst
und der Emitter fehlen noch.

## Aufrufe in die Runtime

Auf der ice machine ist `mk[]` ein eingebauter Befehl. Auf einem nativen Ziel ist es ein Aufruf der
Runtime. `lower_runtime_calls` schreibt jedes `MemAlloc` **vor** der Registervergabe in einen
gewöhnlichen `Call` um. Aufrufkonvention, caller-saved Register und Spilling behandeln ihn dann wie
jeden anderen Call:

```
R5: &i32 = mk[] R3          R5: &i32 = call zkrt_alloc(R3, 0)
R7: &&i32 = mk[] 4          R7: &&i32 = call zkrt_alloc(4, 1)
G256: &intern = mk[] 3      R9: &intern = call zkrt_alloc(3, 0)
                            G256: &intern = R9
```

- Das Ergebnis eines Calls ist immer ein R-Register. Ein Global wird danach per `Bind` beschrieben.
- Der IIC-Pfad (`Backend::Iic`) schreibt nichts um, für den `im` bleibt `mk[]` stehen.
- Alle Symbole der Runtime beginnen mit `zkrt_`. Das kann weder eine zk-Funktion (`zk_`) noch ein
  Label (`zkl_`) sein. Die Builtins behalten ihre Namen (`ice_print`, `ice_len`) und werden ebenfalls
  von der Runtime bereitgestellt.

## `zkrt_alloc(len, pointer_elements)`

- Reserviert ein Objekt mit `len` Elementen auf dem GC-Heap und gibt einen Pointer auf das **erste
  Element** zurück.
- `pointer_elements` (`0` oder `1`) sagt dem GC, ob die Elemente Pointer auf den Heap sind. Alle
  Elemente eines Objekts haben denselben `Kind`, die Information gehört also zum ganzen Objekt
  („ein Objekt, ein Typ“, wie bei den Spill-Slots). Der Compiler bestimmt sie aus dem Kind des
  Ergebnisses: `&T` hat Pointer-Elemente genau dann, wenn `T::is_heap_ref()`.
- Die Runtime-Daten einer Funktion (`&intern`) haben keine Pointer-Elemente. Sobald dort Captures
  liegen, muss das neu entschieden werden.
- Der Speicher wird **genullt**. Während ein Vektor gefüllt wird, kann der Default-Wert selbst
  allozieren und damit den GC auslösen. Der GC darf dabei keinen Müll aus noch nicht
  beschriebenen Pointer-Elementen lesen.

## Layout eines Objekts

```
[p-16]       GC-Wort: Pointer-Flag (später auch das Mark-Bit)
[p-8]        Länge (Anzahl der Elemente)
[p]          Element 0                                   <- p
[p+8]        Element 1
...
```

- Jedes Element belegt **8 Byte**, auch `i32`, `char` oder `bool`. Für Strings ist das
  verschwenderisch, macht aber `MemRead`/`MemWrite` (`[base + 8*idx]`) und den GC einfach.
- `ice_len` liest `[p-8]`, `ice_print` erwartet einen `[char]` in diesem Layout.
