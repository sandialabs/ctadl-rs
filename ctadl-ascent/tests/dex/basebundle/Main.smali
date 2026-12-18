.class public Lrepro/Main;
.super Landroid/app/Activity;

.method public constructor <init>()V
    .registers 1
    invoke-direct {p0}, Landroid/app/Activity;-><init>()V
    return-void
.end method

.method public static native src()Ljava/lang/String;
.end method

.method public static sink(Ljava/lang/String;)V
    .registers 1
    return-void
.end method

.method public static sinkObj(Ljava/lang/Object;)V
    .registers 1
    return-void
.end method

# What R8 emits: the getter rebound to the class that declares it, after a block join.
.method public viaBaseBundle()V
    .registers 3
    invoke-virtual {p0}, Landroid/app/Activity;->getIntent()Landroid/content/Intent;
    move-result-object v0
    invoke-virtual {v0}, Landroid/content/Intent;->getExtras()Landroid/os/Bundle;
    move-result-object v0
    if-eqz v0, :end
    goto :use
    :end
    return-void
    :use
    const-string v1, "EXTRA_URL"
    invoke-virtual {v0, v1}, Landroid/os/BaseBundle;->getString(Ljava/lang/String;)Ljava/lang/String;
    move-result-object v0
    invoke-static {v0}, Lrepro/Main;->sink(Ljava/lang/String;)V
    return-void
.end method

# What javac emits: the getter named on the receiver's static type, Bundle. Same blocks.
.method public viaBundle()V
    .registers 3
    invoke-virtual {p0}, Landroid/app/Activity;->getIntent()Landroid/content/Intent;
    move-result-object v0
    invoke-virtual {v0}, Landroid/content/Intent;->getExtras()Landroid/os/Bundle;
    move-result-object v0
    if-eqz v0, :end
    goto :use
    :end
    return-void
    :use
    const-string v1, "EXTRA_URL"
    invoke-virtual {v0, v1}, Landroid/os/Bundle;->getString(Ljava/lang/String;)Ljava/lang/String;
    move-result-object v0
    invoke-static {v0}, Lrepro/Main;->sink(Ljava/lang/String;)V
    return-void
.end method

# The receiver alone, across the same join: the Bundle reaches the next call's receiver.
.method public receiverOnly()V
    .registers 3
    invoke-virtual {p0}, Landroid/app/Activity;->getIntent()Landroid/content/Intent;
    move-result-object v0
    invoke-virtual {v0}, Landroid/content/Intent;->getExtras()Landroid/os/Bundle;
    move-result-object v0
    if-eqz v0, :end
    goto :use
    :end
    return-void
    :use
    invoke-static {v0}, Lrepro/Main;->sinkObj(Ljava/lang/Object;)V
    return-void
.end method

# A value put under one key and read back under it and under another, both calls rebound to
# BaseBundle by R8.
.method public static keyedBaseBundle()V
    .registers 5
    new-instance v0, Landroid/os/Bundle;
    invoke-direct {v0}, Landroid/os/Bundle;-><init>()V
    invoke-static {}, Lrepro/Main;->src()Ljava/lang/String;
    move-result-object v1
    const-string v2, "k"
    invoke-virtual {v0, v2, v1}, Landroid/os/BaseBundle;->putString(Ljava/lang/String;Ljava/lang/String;)V
    const-string v3, "k"
    invoke-virtual {v0, v3}, Landroid/os/BaseBundle;->getString(Ljava/lang/String;)Ljava/lang/String;
    move-result-object v1
    invoke-static {v1}, Lrepro/Main;->sink(Ljava/lang/String;)V
    const-string v4, "other"
    invoke-virtual {v0, v4}, Landroid/os/BaseBundle;->getString(Ljava/lang/String;)Ljava/lang/String;
    move-result-object v1
    invoke-static {v1}, Lrepro/Main;->sinkObj(Ljava/lang/Object;)V
    return-void
.end method

# The same through PersistableBundle, named as javac names an inherited method: on the
# receiver's static type.
.method public static keyedPersistableBundle()V
    .registers 5
    new-instance v0, Landroid/os/PersistableBundle;
    invoke-direct {v0}, Landroid/os/PersistableBundle;-><init>()V
    invoke-static {}, Lrepro/Main;->src()Ljava/lang/String;
    move-result-object v1
    const-string v2, "k"
    invoke-virtual {v0, v2, v1}, Landroid/os/PersistableBundle;->putString(Ljava/lang/String;Ljava/lang/String;)V
    const-string v3, "k"
    invoke-virtual {v0, v3}, Landroid/os/PersistableBundle;->getString(Ljava/lang/String;)Ljava/lang/String;
    move-result-object v1
    invoke-static {v1}, Lrepro/Main;->sink(Ljava/lang/String;)V
    const-string v4, "other"
    invoke-virtual {v0, v4}, Landroid/os/PersistableBundle;->getString(Ljava/lang/String;)Ljava/lang/String;
    move-result-object v1
    invoke-static {v1}, Lrepro/Main;->sinkObj(Ljava/lang/Object;)V
    return-void
.end method

# As R8 allocates registers: the key register is reused, for the result and the next key, and
# the second call reaches the key through a move. No key register has a single definition.
.method public static keyedRegisterReuse()V
    .registers 4
    new-instance v0, Landroid/os/Bundle;
    invoke-direct {v0}, Landroid/os/Bundle;-><init>()V
    invoke-static {}, Lrepro/Main;->src()Ljava/lang/String;
    move-result-object v1
    const-string v2, "k"
    invoke-virtual {v0, v2, v1}, Landroid/os/BaseBundle;->putString(Ljava/lang/String;Ljava/lang/String;)V
    move-object v3, v2
    invoke-virtual {v0, v3}, Landroid/os/BaseBundle;->getString(Ljava/lang/String;)Ljava/lang/String;
    move-result-object v2
    invoke-static {v2}, Lrepro/Main;->sink(Ljava/lang/String;)V
    const-string v2, "other"
    invoke-virtual {v0, v2}, Landroid/os/BaseBundle;->getString(Ljava/lang/String;)Ljava/lang/String;
    move-result-object v2
    invoke-static {v2}, Lrepro/Main;->sinkObj(Ljava/lang/Object;)V
    return-void
.end method
