/* tslint:disable */
/* eslint-disable */

/**
 * Integer type
 *
 * Primary usage is exporting Rust value into Node world.
 * For most cases, it is prefered using i32 or u32 for integer parameter.
 * Some Node library function, however, accept safe-integer and infinite as integer.
 * Integer covers such cases.
 */
export class Integer {
    private constructor();
    free(): void;
    [Symbol.dispose](): void;
}

export function start(): Promise<any>;
