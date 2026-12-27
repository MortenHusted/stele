module Demo.Program

open Demo.Shapes

let direct shape = area shape
let qualified shape = Shapes.area (shape)
let piped shape = shape |> scale 2.0 |> area
let backward shape = area <| shape
let partial () = scale 3.0
let mapped shapes = List.map area shapes
let composed () = scale 2.0 >> area
let apply (f: Shape -> float) shape = f shape

let viaValue shape =
    let measure = area
    measure shape

let nested shapes = shapes |> List.map (fun shape -> area shape)
let quoted () = <@ area (Circle 1.0) @>
let atLoad = area (Square 2.0)

// The text before this call is not ASCII and holds a surrogate pair.
let unicode shape = ("æ𝄞", area shape)

#if FAST
let choose shape = area shape
#else
let choose shape = scale 1.0 shape
#endif
