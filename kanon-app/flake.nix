{
  description = "Kanon Feeds — the Basecamp mini-app over the kanon_relayer module (U2)";

  nixConfig = {
    extra-substituters = [ "https://cache.nix.logos.co/public" ];
    extra-trusted-public-keys = [ "public:l4HrXgL4nw246+LBh2SOJyhz64BoGegOYLheT/iIAPU=" ];
  };

  inputs = {
    # The builder kanon-module is built with, so the two agree on the host ABI.
    logos-module-builder.url = "github:logos-co/logos-module-builder/0.3.1";

    # The core module every read goes through. The input's name is the module's,
    # which is how mkLogosQmlModule finds a metadata.json dependency.
    kanon_relayer = {
      url = "path:../kanon-module";
      inputs.logos-module-builder.follows = "logos-module-builder";
    };
  };

  outputs = inputs@{ logos-module-builder, ... }:
    logos-module-builder.lib.mkLogosQmlModule {
      src = ./.;
      configFile = ./metadata.json;
      flakeInputs = inputs;
    };
}
