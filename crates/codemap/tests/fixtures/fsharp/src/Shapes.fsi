namespace Demo

module Shapes =
    type Shape =
        | Circle of radius: float
        | Square of side: float

    val area: shape: Shape -> float
    val scale: factor: float -> shape: Shape -> Shape
