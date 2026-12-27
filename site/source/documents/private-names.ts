//! Names of private hosts, which do not belong on a public site.

/** The names and addresses. */
export const PRIVATE_NAMES = /compute[12]\b|\b10\.10\.\d+\.\d+|household|homelab/i;
