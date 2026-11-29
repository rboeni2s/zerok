# Entwurf: Spilling auf den Stack mit Pointer-Unterscheidung

Status: Schritte 1 bis 7 umgesetzt (`zerok/src/spill/spill_code.rs`, `zerok/src/spill/solver.rs`).
Prolog und GC (Schritte 8 bis 10) fehlen noch. Baut auf dem Interferenzgraphen und der Färbung in
`zerok/src/spill/` auf (siehe auch `register_interface.md`).

## Ziel

Findet die Färbung für ein virtuelles Register keine Farbe, wird es in den Speicher ausgelagert.
Dabei gilt:

- Gespillt wird **in den Stackframe** der Funktion, nicht auf den Heap.
- Ein späterer, **präziser Garbage Collector** muss erkennen können, welche gespillten Werte
  Pointer auf den Heap sind.
- Diese Information soll **nicht** ein ganzes Wort pro Slot kosten.

## Abgrenzung zum Vorgehen aus der Vorlesung

In der Vorlesung (`ice2_07_spilling.pdf`, Folie 7 und 8) bekommt jede Funktion ein virtuelles
Register `RS`, das auf einen Bereich **auf dem Heap** zeigt (`RS:* = mk[] 20`). Jeder Platz ist
dort ein **Paar**: Wert und Typwort (`1` = Haldenadresse, `0` = Zahl). Das Typwort ist nötig,
weil der Bereich den Typ `*` hat („eine Haldenadresse, über ihre Plätze sage ich nichts“). Der GC
sieht nur das Array und kann aus nichts anderem ablesen, was in einem Platz liegt.

Bei uns ist diese Information schon zur **Compile-Zeit** bekannt:

1. Jedes virtuelle Register hat einen festen `Kind`. Jede Definition trägt ihn über `IrTypedReg`.
2. Jedes gespillte Register bekommt **seinen eigenen Slot**.

Ob ein Slot einen Pointer hält, ist damit eine **Eigenschaft des Slots** und muss nicht zur Laufzeit
neben jedem Wert stehen. Statt eines Typworts pro Slot reicht ein **Header-Wort pro Frame**.

| | Vorlesung | dieser Entwurf |
|---|---|---|
| Ort | Heap-Bereich über `RS` | Stackframe, relativ zu `rbp` |
| Typinformation | ein Typwort pro Slot | Pointer-Slots liegen zusammen, ein Header-Wort pro Frame |
| Kosten pro Slot | 16 Byte | 8 Byte |
| Kosten pro Frame | Allokation des Bereichs, ein Register (`RS`) | ein `mov` im Prolog, 8 Byte |

## Frame-Layout

```
[rbp+8]          Rücksprungadresse
[rbp]            alter rbp                     <- rbp
[rbp-8]          N = Anzahl der Pointer-Slots  (Header)
[rbp-16]         Pointer-Slot 0
...
[rbp-8(N+1)]     Pointer-Slot N-1
...              Wert-Slots (Zahlen, Floats, Labels)
                 gesicherte callee-saved Register
```

- Alle Slots sind 8 Byte groß, auch für `i32`, `f32` usw.
- Der **Header** steht immer an `[rbp-8]`, auch wenn `N = 0` ist. Nur so kann der GC jeden Frame
  gleich behandeln.
- **Pointer-Slots liegen zusammen** direkt unter dem Header. Die Wert-Slots folgen dahinter.
- Die Pointer-Slots werden im Prolog **mit 0 gefüllt**. Ein präziser GC darf keinen Müll aus einem
  Slot lesen, der noch nie beschrieben wurde. Ein veralteter, aber gültiger Pointer ist dagegen
  harmlos: Das Objekt bleibt dann nur etwas zu lange leben.

### Wie der GC die Frames liest

```
frame = rbp
solange frame zu zerok gehört:
    n = [frame - 8]
    für i in 0..n:
        root(frame - 16 - 8*i)
    frame = [frame]          ; alter rbp
```

Dafür muss jede zerok-Funktion `rbp` als Frame-Pointer verwenden. Das ist schon so, `rbp` ist nicht
vergebbar. Außerdem muss der Lauf an der Grenze zu fremden Frames (Runtime, C) enden, zum Beispiel
an einem Marker im Frame des Einstiegspunkts.

### Alternative: Frame-Tabellen

Noch sparsamer wäre eine statische Tabelle pro Funktion, die über die Rücksprungadresse gesucht
wird, so wie OCaml oder Go es machen. Das spart das Header-Wort, macht den GC aber deutlich
aufwendiger. Für den Anfang reicht der Header.

## Pointer oder Wert?

Entschieden wird über den `Kind` des gespillten Registers:

```rust
impl Kind
{
    /// Values of this kind point into the gc heap (vectors, strings, references)
    pub fn is_heap_ref(self) -> bool
    {
        matches!(self, Kind::Ref(_))
    }
}
```

Sonderfälle:

- **`Kind::Intern`** selbst ist kein Heap-Pointer, so ist zum Beispiel die Funktionsadresse
  (`R(fn_addr, Kind::Intern)`) typisiert. Die Runtime-Daten einer Funktion haben dagegen den Typ
  `&intern` (`Kind::Intern.referenced()`) und zählen damit als Pointer. `Intern` muss also nicht
  aufgeteilt werden.
- **`Kind::AnyRef`** kommt nie als Typ eines Werts vor, nur bei Parametern von Builtins.
- Ein Register, das einmal als Pointer und einmal als Zahl geschrieben wird, würde das Prinzip
  „ein Slot, ein Typ“ brechen. `insert_spill_code` prüft das mit einem `debug_assert`, so wie
  `register_classes` es schon für die Registerklassen tut.

## IR-Erweiterung

Neu im `ir`-Crate:

```rust
/// A stack slot for spilled registers. Pointer slots are scanned by the gc, value slots are not
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot
{
    Ptr(usize),
    Val(usize),
}

/// Writes `value` into the stack slot `slot` of the current function (spill code)
SpillStore { value: T, slot: Slot },

/// Reads the stack slot `slot` of the current function into `reg` (spill code)
SpillLoad { reg: IrTypedReg<K>, slot: Slot },

/// The spill slots of the current function, inserted right after its `Func`
Frame { ptr_slots: usize, val_slots: usize },
```

Anzupassen sind außerdem:

- `CfgRegs` in `zerok/src/spill/cfg.rs`: `SpillStore` liest `value`, `SpillLoad` definiert `reg`,
  `Frame` liest und schreibt nichts.
- `cfg_successors`: nichts Neues, alle drei Befehle laufen zum nächsten Befehl weiter.
- die IIC-Ausgabe in `ir/src/iic.rs`.

### Der `Frame`-Befehl

Nach der letzten Runde des Solvers steht die Zahl der Slots fest. Dann fügt der Solver direkt
hinter dem `Func` einen `Frame` mit dem fertigen `FrameLayout` ein. Das passiert in **jeder**
Funktion, auch ohne Spills, weil der GC den Header in jedem Frame erwartet.

Je nach Ziel wird der `Frame` anders übersetzt:

- **Maschinencode:** Er wird zum Prolog: Header `N` schreiben, Pointer-Slots nullen, Platz für
  `FrameLayout::size()` reservieren.
- **IIC (für den `im`):** Dort gibt es keinen Stack. Die Slots liegen in zwei Arrays, die bei
  jedem Aufruf neu angelegt werden und sich damit wie ein Stackframe verhalten, auch bei Rekursion:

  ```
  define zk_float_across_call(R349: f64):
  RSVAL: im_spill_stub = mk[] 2
      RSVAL[0] = R349
      ...
  ```

  Ein Array wird nur angelegt, wenn es mindestens einen Slot dieser Art gibt. Ein leerer `Frame`
  erzeugt im IIC eine Leerzeile.

## Slot-Vergabe

```rust
#[derive(Debug, Default, Clone, Copy)]
pub struct FrameLayout
{
    pub ptr_slots: usize,
    pub val_slots: usize,
}

impl FrameLayout
{
    fn alloc(&mut self, kind: Kind) -> Slot
    {
        if kind.is_heap_ref()
        {
            self.ptr_slots += 1;
            Slot::Ptr(self.ptr_slots - 1)
        }
        else
        {
            self.val_slots += 1;
            Slot::Val(self.val_slots - 1)
        }
    }

    /// Offset of `slot` relative to rbp (the header lives at -8)
    pub fn offset(&self, slot: Slot) -> i64
    {
        match slot
        {
            Slot::Ptr(i) => -16 - 8 * i as i64,
            Slot::Val(i) => -16 - 8 * (self.ptr_slots + i) as i64,
        }
    }

    /// Bytes needed below rbp for the header and all slots
    pub fn size(&self) -> usize
    {
        8 * (1 + self.ptr_slots + self.val_slots)
    }
}
```

Im IR stehen nur die **abstrakten** Slot-Nummern. Die Offsets rechnet erst der Codegen mit dem
fertigen `FrameLayout` aus. Neue Pointer-Slots dürfen deshalb auch in einer späteren Runde des
Solvers noch dazukommen, die Wert-Slots verschieben sich dann einfach.

## Spill-Code einfügen

Es gelten die drei Regeln aus der Vorlesung (Folie 3), angewendet auf jedes gespillte Register
`v` mit Slot `s`:

| wo | was |
|---|---|
| vor der Instruktion | für jeden gelesenen Spill `v`: frisches `t`, `t = SpillLoad s` |
| in der Instruktion | `v` durch `t` ersetzen |
| nach der Instruktion | für jeden geschriebenen Spill `v`: frisches `t'`, `SpillStore s, t'` |

- Frische Register kommen aus dem Register-Zähler der Funktion (`reg_util::RegCounter`), den
  Annotator, IR-Generierung und `color_and_spill` gemeinsam benutzen. Die Registernummern beginnen
  in jeder Funktion neu.
- Ein Register, das in derselben Instruktion mehrfach gelesen wird (`x * x`), wird nur einmal
  geladen.
- **Parameter:** `Func` *schreibt* seine Parameter (Folie 12). Durch die Kopien der
  Aufrufkonvention (`convention.rs`) stehen in `Func` nur noch gepinnte Register, die nie gespillt
  werden. Gespillt wird das eigentliche Parameter-Register, das im `Bind` direkt danach
  geschrieben wird. Ohne die Kopien (Stack-Parameter) wird der Parameter in `Func` durch ein
  frisches Register ersetzt, direkt danach folgt der `SpillStore`.

Beispiel aus `float_across_call` (`spilling.zk`), wo `x` und `y` gespillt werden:

```
vorher                         nachher
Func(R0: f64)                  Func(R10: f64)
                               SpillStore Val(0), R10
R1 = R0 * R0                   R11 = SpillLoad Val(0)
                               R12 = R11 * R11
                               SpillStore Val(1), R12
R2 = Call id(1)                R2 = Call id(1)
R3 = R1 + R0                   R13 = SpillLoad Val(1)
                               R14 = SpillLoad Val(0)
                               R3 = R13 + R14
```

Über den Call lebt danach kein Float-Register mehr.

## Die Solver-Schleife

```
0. A ≤ k prüfen, sonst Abbruch mit Fehlermeldung
1. Liveness, Interferenzgraph, Precoloring
2. färben (Temps aus no_spill nie als Spill-Kandidat)
3. keine Spills -> fertig, Rückgabe (Graph, FrameLayout)
4. Spill-Code einfügen, neue Temps in no_spill aufnehmen, weiter bei 1
```

Die Schleife terminiert aus zwei Gründen (Folie 14 bis 17):

- **Unendliche Kosten für Spill-Temps.** Ein frisches Temp lebt nur über eine Instruktion. Würde
  man es erneut spillen, würde die Schleife sich selbst füttern. In der Färbung werden Knoten aus
  `no_spill` deshalb nie als Spill-Kandidat gewählt. Nur wenn ausschließlich solche Knoten übrig
  bleiben, ist der Graph wirklich nicht färbbar.
- **A ≤ k.** `A` ist der Registerbedarf der breitesten Instruktion, also ihre Operanden plus ihr
  Ziel. Ist `A > k`, hilft kein Spilling. Diese Prüfung fehlt bisher.

Das bisherige `assert_ne!(old_spills, spills)` ersetzt ein `debug_assert`, das sicherstellt, dass
kein Register aus `no_spill` gespillt wurde. Der Vergleich der `Vec`s hängt von der
Iterationsreihenfolge des `HashSet` in `color` ab und ist deshalb unzuverlässig.

## Grenze: Pointer in Registern

Das Frame-Layout deckt nur **gespillte** Pointer ab. Ein Pointer, der in einem callee-saved
Register (z.B. `rbx`) über einen Aufruf lebt, der den GC auslösen kann, ist ebenfalls eine Wurzel.
Der GC weiß davon nichts. Es gibt zwei Möglichkeiten:

1. **Einfach:** In `precolor` bekommt jeder Pointer, der über einen Call live ist, zusätzlich
   Interferes-Kanten zu allen callee-saved Registern. Er landet dann zwangsläufig in einem
   Pointer-Slot. Das kostet ein paar Loads, ist aber sofort GC-sicher.
2. **Aufwendig:** Eine Stack-Map pro Call-Stelle, die auch festhält, welche callee-saved Register
   Pointer enthalten. So machen es LLVMs Statepoints.

Vorgesehen ist Variante 1, aber erst dann, wenn der GC tatsächlich kommt.

## Umsetzungsschritte

1. `Slot`, `SpillStore` und `SpillLoad` im `ir`-Crate, IIC-Ausgabe
2. `CfgRegs` für die neuen Befehle
3. `Kind::is_heap_ref`, Entscheidung zu `Kind::Intern`
4. `FrameLayout` und `insert_spill_code` (mit `rename_uses` / `rename_def`)
5. `color` bekommt `no_spill`, der Solver gibt `(IntfGraph, FrameLayout)` zurück
6. Solver: Prüfung `A ≤ k`, `pass` hochzählen, Abbruch über `no_spill`
7. Test: `zk_src/spilling.zk` muss in der zweiten Runde ohne Spills fertig werden

Später, mit dem Codegen bzw. dem GC:

8. Prolog: Header schreiben, Pointer-Slots nullen, Platz für `FrameLayout::size()` reservieren
9. Pointer über Calls aus den callee-saved Registern fernhalten (siehe oben)
10. GC: Frames über die `rbp`-Kette ablaufen

## Spätere Verbesserungen

- Spill-Kosten nach `cost/grad` mit dem Gewicht 10^Schleifentiefe (Folie 17) statt nur „höchster
  Grad“
- Rematerialisierung: Konstanten neu berechnen statt sie zu laden (Folie 21)
- Speicher-Operanden: x86 kann `add rax, [rbp-8]` direkt, dafür braucht es keinen Temp
