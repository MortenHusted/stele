namespace Demo

module Shapes =
    type Shape =
        | Circle of radius: float
        | Square of side: float

    let private square value = value * value

    let area shape =
        match shape with
        | Circle radius -> 3.0 * square radius
        | Square side -> square side

    let scale factor shape =
        match shape with
        | Circle radius -> Circle(factor * radius)
        | Square side -> Square(factor * side)
