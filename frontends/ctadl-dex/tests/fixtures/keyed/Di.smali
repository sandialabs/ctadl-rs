# A lookup by constant key, shaped like a dependency-injection container: get(id) passes the id
# to a dispatcher that picks a table from (id >> 8) & 0xf, and each table picks a case from id & 0xff
# behind an `if` guard. Table 0's case 2 is an alias for key 0x100.
.class public Lkeyed/Di;
.super Ljava/lang/Object;

.method public static get(I)Ljava/lang/Object;
    .registers 2
    invoke-static {p0}, Lkeyed/Di;->dispatch(I)Ljava/lang/Object;
    move-result-object v0
    return-object v0
.end method

.method public static dispatch(I)Ljava/lang/Object;
    .registers 3
    shr-int/lit8 v0, p0, 0x8
    and-int/lit8 v0, v0, 0xf
    packed-switch v0, :tables
    new-instance v1, Ljava/lang/RuntimeException;
    invoke-direct {v1}, Ljava/lang/RuntimeException;-><init>()V
    throw v1
    :t0
    invoke-static {p0}, Lkeyed/Di;->table0(I)Ljava/lang/Object;
    move-result-object v1
    return-object v1
    :t1
    invoke-static {p0}, Lkeyed/Di;->table1(I)Ljava/lang/Object;
    move-result-object v1
    return-object v1
    :tables
    .packed-switch 0x0
        :t0
        :t1
    .end packed-switch
.end method

.method public static table0(I)Ljava/lang/Object;
    .registers 3
    and-int/lit16 v0, p0, 0xff
    const/4 v1, 0x2
    if-gt v0, v1, :bad
    packed-switch v0, :cases
    :bad
    const/4 v1, 0x0
    return-object v1
    :a
    new-instance v1, Lkeyed/A;
    invoke-direct {v1}, Lkeyed/A;-><init>()V
    return-object v1
    :b
    new-instance v1, Lkeyed/B;
    invoke-direct {v1}, Lkeyed/B;-><init>()V
    return-object v1
    :alias
    const/16 v1, 0x100
    invoke-static {v1}, Lkeyed/Di;->get(I)Ljava/lang/Object;
    move-result-object v1
    return-object v1
    :cases
    .packed-switch 0x0
        :a
        :b
        :alias
    .end packed-switch
.end method

# As in a large container's tables, table 1 hands a case past its switch to an overflow table,
# passing the key and the decoded case; the overflow table is keyed by the case, its second
# argument.
.method public static table1(I)Ljava/lang/Object;
    .registers 3
    and-int/lit16 v0, p0, 0xff
    packed-switch v0, :cases
    invoke-static {p0, v0}, Lkeyed/Di;->overflow(II)Ljava/lang/Object;
    move-result-object v1
    return-object v1
    :c
    new-instance v1, Lkeyed/C;
    invoke-direct {v1}, Lkeyed/C;-><init>()V
    return-object v1
    :cases
    .packed-switch 0x0
        :c
    .end packed-switch
.end method

.method public static overflow(II)Ljava/lang/Object;
    .registers 3
    packed-switch p1, :cases
    const/4 v0, 0x0
    return-object v0
    :a
    new-instance v0, Lkeyed/A;
    invoke-direct {v0}, Lkeyed/A;-><init>()V
    return-object v0
    :b
    new-instance v0, Lkeyed/B;
    invoke-direct {v0}, Lkeyed/B;-><init>()V
    return-object v0
    :cases
    .packed-switch 0x5
        :a
        :b
    .end packed-switch
.end method

# Key 1 is table 0, case 1: B.
.method public static useB()Ljava/lang/String;
    .registers 1
    const/4 v0, 0x1
    invoke-static {v0}, Lkeyed/Di;->get(I)Ljava/lang/Object;
    move-result-object v0
    invoke-virtual {v0}, Ljava/lang/Object;->toString()Ljava/lang/String;
    move-result-object v0
    return-object v0
.end method

# Key 2 is table 0's alias for key 0x100, which is table 1, case 0: C.
.method public static useAlias()Ljava/lang/String;
    .registers 1
    const/4 v0, 0x2
    invoke-static {v0}, Lkeyed/Di;->get(I)Ljava/lang/Object;
    move-result-object v0
    invoke-virtual {v0}, Ljava/lang/Object;->toString()Ljava/lang/String;
    move-result-object v0
    return-object v0
.end method

# Key 0x105 is table 1, case 5, which table 1 hands to the overflow table: A.
.method public static useOverflow()Ljava/lang/String;
    .registers 1
    const/16 v0, 0x105
    invoke-static {v0}, Lkeyed/Di;->get(I)Ljava/lang/Object;
    move-result-object v0
    invoke-virtual {v0}, Ljava/lang/Object;->toString()Ljava/lang/String;
    move-result-object v0
    return-object v0
.end method

# An unknown key reaches every case.
.method public static useUnknown(I)Ljava/lang/String;
    .registers 1
    invoke-static {p0}, Lkeyed/Di;->get(I)Ljava/lang/Object;
    move-result-object p0
    invoke-virtual {p0}, Ljava/lang/Object;->toString()Ljava/lang/String;
    move-result-object p0
    return-object p0
.end method

# A recursive encoder passes itself a value computed from its key: specialized for 1000, it
# still calls the general enc for 1000 >> 7, or every level would ask for a specialization.
.method public static enc(I)V
    .registers 2
    if-eqz p0, :done
    shr-int/lit8 v0, p0, 0x7
    invoke-static {v0}, Lkeyed/Di;->enc(I)V
    :done
    return-void
.end method

.method public static useEnc()V
    .registers 1
    const/16 v0, 0x3e8
    invoke-static {v0}, Lkeyed/Di;->enc(I)V
    return-void
.end method

# A massive dispatcher: 64 cases. A call with an unknown key reaches no specialization and is
# dropped; one with a constant key reaches its own.
.method public static big(I)Ljava/lang/Object;
    .registers 2
    packed-switch p0, :cases
    const/4 v0, 0x0
    return-object v0
    :c0
    new-instance v0, Lkeyed/A;
    invoke-direct {v0}, Lkeyed/A;-><init>()V
    return-object v0
    :c1
    new-instance v0, Lkeyed/B;
    invoke-direct {v0}, Lkeyed/B;-><init>()V
    return-object v0
    :c2
    new-instance v0, Lkeyed/A;
    invoke-direct {v0}, Lkeyed/A;-><init>()V
    return-object v0
    :c3
    new-instance v0, Lkeyed/B;
    invoke-direct {v0}, Lkeyed/B;-><init>()V
    return-object v0
    :c4
    new-instance v0, Lkeyed/A;
    invoke-direct {v0}, Lkeyed/A;-><init>()V
    return-object v0
    :c5
    new-instance v0, Lkeyed/B;
    invoke-direct {v0}, Lkeyed/B;-><init>()V
    return-object v0
    :c6
    new-instance v0, Lkeyed/A;
    invoke-direct {v0}, Lkeyed/A;-><init>()V
    return-object v0
    :c7
    new-instance v0, Lkeyed/B;
    invoke-direct {v0}, Lkeyed/B;-><init>()V
    return-object v0
    :c8
    new-instance v0, Lkeyed/A;
    invoke-direct {v0}, Lkeyed/A;-><init>()V
    return-object v0
    :c9
    new-instance v0, Lkeyed/B;
    invoke-direct {v0}, Lkeyed/B;-><init>()V
    return-object v0
    :c10
    new-instance v0, Lkeyed/A;
    invoke-direct {v0}, Lkeyed/A;-><init>()V
    return-object v0
    :c11
    new-instance v0, Lkeyed/B;
    invoke-direct {v0}, Lkeyed/B;-><init>()V
    return-object v0
    :c12
    new-instance v0, Lkeyed/A;
    invoke-direct {v0}, Lkeyed/A;-><init>()V
    return-object v0
    :c13
    new-instance v0, Lkeyed/B;
    invoke-direct {v0}, Lkeyed/B;-><init>()V
    return-object v0
    :c14
    new-instance v0, Lkeyed/A;
    invoke-direct {v0}, Lkeyed/A;-><init>()V
    return-object v0
    :c15
    new-instance v0, Lkeyed/B;
    invoke-direct {v0}, Lkeyed/B;-><init>()V
    return-object v0
    :c16
    new-instance v0, Lkeyed/A;
    invoke-direct {v0}, Lkeyed/A;-><init>()V
    return-object v0
    :c17
    new-instance v0, Lkeyed/B;
    invoke-direct {v0}, Lkeyed/B;-><init>()V
    return-object v0
    :c18
    new-instance v0, Lkeyed/A;
    invoke-direct {v0}, Lkeyed/A;-><init>()V
    return-object v0
    :c19
    new-instance v0, Lkeyed/B;
    invoke-direct {v0}, Lkeyed/B;-><init>()V
    return-object v0
    :c20
    new-instance v0, Lkeyed/A;
    invoke-direct {v0}, Lkeyed/A;-><init>()V
    return-object v0
    :c21
    new-instance v0, Lkeyed/B;
    invoke-direct {v0}, Lkeyed/B;-><init>()V
    return-object v0
    :c22
    new-instance v0, Lkeyed/A;
    invoke-direct {v0}, Lkeyed/A;-><init>()V
    return-object v0
    :c23
    new-instance v0, Lkeyed/B;
    invoke-direct {v0}, Lkeyed/B;-><init>()V
    return-object v0
    :c24
    new-instance v0, Lkeyed/A;
    invoke-direct {v0}, Lkeyed/A;-><init>()V
    return-object v0
    :c25
    new-instance v0, Lkeyed/B;
    invoke-direct {v0}, Lkeyed/B;-><init>()V
    return-object v0
    :c26
    new-instance v0, Lkeyed/A;
    invoke-direct {v0}, Lkeyed/A;-><init>()V
    return-object v0
    :c27
    new-instance v0, Lkeyed/B;
    invoke-direct {v0}, Lkeyed/B;-><init>()V
    return-object v0
    :c28
    new-instance v0, Lkeyed/A;
    invoke-direct {v0}, Lkeyed/A;-><init>()V
    return-object v0
    :c29
    new-instance v0, Lkeyed/B;
    invoke-direct {v0}, Lkeyed/B;-><init>()V
    return-object v0
    :c30
    new-instance v0, Lkeyed/A;
    invoke-direct {v0}, Lkeyed/A;-><init>()V
    return-object v0
    :c31
    new-instance v0, Lkeyed/B;
    invoke-direct {v0}, Lkeyed/B;-><init>()V
    return-object v0
    :c32
    new-instance v0, Lkeyed/A;
    invoke-direct {v0}, Lkeyed/A;-><init>()V
    return-object v0
    :c33
    new-instance v0, Lkeyed/B;
    invoke-direct {v0}, Lkeyed/B;-><init>()V
    return-object v0
    :c34
    new-instance v0, Lkeyed/A;
    invoke-direct {v0}, Lkeyed/A;-><init>()V
    return-object v0
    :c35
    new-instance v0, Lkeyed/B;
    invoke-direct {v0}, Lkeyed/B;-><init>()V
    return-object v0
    :c36
    new-instance v0, Lkeyed/A;
    invoke-direct {v0}, Lkeyed/A;-><init>()V
    return-object v0
    :c37
    new-instance v0, Lkeyed/B;
    invoke-direct {v0}, Lkeyed/B;-><init>()V
    return-object v0
    :c38
    new-instance v0, Lkeyed/A;
    invoke-direct {v0}, Lkeyed/A;-><init>()V
    return-object v0
    :c39
    new-instance v0, Lkeyed/B;
    invoke-direct {v0}, Lkeyed/B;-><init>()V
    return-object v0
    :c40
    new-instance v0, Lkeyed/A;
    invoke-direct {v0}, Lkeyed/A;-><init>()V
    return-object v0
    :c41
    new-instance v0, Lkeyed/B;
    invoke-direct {v0}, Lkeyed/B;-><init>()V
    return-object v0
    :c42
    new-instance v0, Lkeyed/A;
    invoke-direct {v0}, Lkeyed/A;-><init>()V
    return-object v0
    :c43
    new-instance v0, Lkeyed/B;
    invoke-direct {v0}, Lkeyed/B;-><init>()V
    return-object v0
    :c44
    new-instance v0, Lkeyed/A;
    invoke-direct {v0}, Lkeyed/A;-><init>()V
    return-object v0
    :c45
    new-instance v0, Lkeyed/B;
    invoke-direct {v0}, Lkeyed/B;-><init>()V
    return-object v0
    :c46
    new-instance v0, Lkeyed/A;
    invoke-direct {v0}, Lkeyed/A;-><init>()V
    return-object v0
    :c47
    new-instance v0, Lkeyed/B;
    invoke-direct {v0}, Lkeyed/B;-><init>()V
    return-object v0
    :c48
    new-instance v0, Lkeyed/A;
    invoke-direct {v0}, Lkeyed/A;-><init>()V
    return-object v0
    :c49
    new-instance v0, Lkeyed/B;
    invoke-direct {v0}, Lkeyed/B;-><init>()V
    return-object v0
    :c50
    new-instance v0, Lkeyed/A;
    invoke-direct {v0}, Lkeyed/A;-><init>()V
    return-object v0
    :c51
    new-instance v0, Lkeyed/B;
    invoke-direct {v0}, Lkeyed/B;-><init>()V
    return-object v0
    :c52
    new-instance v0, Lkeyed/A;
    invoke-direct {v0}, Lkeyed/A;-><init>()V
    return-object v0
    :c53
    new-instance v0, Lkeyed/B;
    invoke-direct {v0}, Lkeyed/B;-><init>()V
    return-object v0
    :c54
    new-instance v0, Lkeyed/A;
    invoke-direct {v0}, Lkeyed/A;-><init>()V
    return-object v0
    :c55
    new-instance v0, Lkeyed/B;
    invoke-direct {v0}, Lkeyed/B;-><init>()V
    return-object v0
    :c56
    new-instance v0, Lkeyed/A;
    invoke-direct {v0}, Lkeyed/A;-><init>()V
    return-object v0
    :c57
    new-instance v0, Lkeyed/B;
    invoke-direct {v0}, Lkeyed/B;-><init>()V
    return-object v0
    :c58
    new-instance v0, Lkeyed/A;
    invoke-direct {v0}, Lkeyed/A;-><init>()V
    return-object v0
    :c59
    new-instance v0, Lkeyed/B;
    invoke-direct {v0}, Lkeyed/B;-><init>()V
    return-object v0
    :c60
    new-instance v0, Lkeyed/A;
    invoke-direct {v0}, Lkeyed/A;-><init>()V
    return-object v0
    :c61
    new-instance v0, Lkeyed/B;
    invoke-direct {v0}, Lkeyed/B;-><init>()V
    return-object v0
    :c62
    new-instance v0, Lkeyed/A;
    invoke-direct {v0}, Lkeyed/A;-><init>()V
    return-object v0
    :c63
    new-instance v0, Lkeyed/B;
    invoke-direct {v0}, Lkeyed/B;-><init>()V
    return-object v0
    :cases
    .packed-switch 0x0
        :c0
        :c1
        :c2
        :c3
        :c4
        :c5
        :c6
        :c7
        :c8
        :c9
        :c10
        :c11
        :c12
        :c13
        :c14
        :c15
        :c16
        :c17
        :c18
        :c19
        :c20
        :c21
        :c22
        :c23
        :c24
        :c25
        :c26
        :c27
        :c28
        :c29
        :c30
        :c31
        :c32
        :c33
        :c34
        :c35
        :c36
        :c37
        :c38
        :c39
        :c40
        :c41
        :c42
        :c43
        :c44
        :c45
        :c46
        :c47
        :c48
        :c49
        :c50
        :c51
        :c52
        :c53
        :c54
        :c55
        :c56
        :c57
        :c58
        :c59
        :c60
        :c61
        :c62
        :c63
    .end packed-switch
.end method

.method public static useBig()Ljava/lang/Object;
    .registers 1
    const/4 v0, 0x1
    invoke-static {v0}, Lkeyed/Di;->big(I)Ljava/lang/Object;
    move-result-object v0
    return-object v0
.end method

.method public static useBigUnknown(I)Ljava/lang/Object;
    .registers 1
    invoke-static {p0}, Lkeyed/Di;->big(I)Ljava/lang/Object;
    move-result-object p0
    return-object p0
.end method

# Two more unknown-key calls to the massive dispatcher, in a method whose name sorts first.
.method public static twiceBigUnknown(I)Ljava/lang/Object;
    .registers 2
    invoke-static {p0}, Lkeyed/Di;->big(I)Ljava/lang/Object;
    invoke-static {p0}, Lkeyed/Di;->big(I)Ljava/lang/Object;
    move-result-object v0
    return-object v0
.end method
