cmake_minimum_required(VERSION 3.16)
project(nuvra-dolphin VERSION 0.1.0 LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)

# Núcleo sem Qt: socket com prazo curto, JSON, escopo, ícone e menu. Testado sem KDE.
add_library(nuvra_dolphin_core STATIC src/core/nuvra_core.cpp)
target_include_directories(nuvra_dolphin_core PUBLIC src)
set_target_properties(nuvra_dolphin_core PROPERTIES POSITION_INDEPENDENT_CODE ON)
target_compile_options(nuvra_dolphin_core PRIVATE -Wall -Wextra)

include(CTest)
if(BUILD_TESTING)
    find_package(Threads REQUIRED)
    add_executable(nuvra_dolphin_tests tests/test_core.cpp)
    target_link_libraries(nuvra_dolphin_tests PRIVATE nuvra_dolphin_core Threads::Threads)
    add_test(NAME nuvra_dolphin_core COMMAND nuvra_dolphin_tests)
endif()

# Plugins do Dolphin (KDE Plasma 6). Sem KF6/ECM, só o núcleo e os testes são compilados.
option(NUVRA_BUILD_PLUGINS "Compilar os plugins do Dolphin (precisa de KF6 KIO e ECM)" ON)
if(NUVRA_BUILD_PLUGINS)
    find_package(ECM 6.0 QUIET NO_MODULE)
    if(ECM_FOUND)
        set(CMAKE_MODULE_PATH ${ECM_MODULE_PATH})
        include(KDEInstallDirs)
        include(KDECMakeSettings)
        include(KDECompilerSettings NO_POLICY_SCOPE)
        find_package(Qt6 6.5 REQUIRED COMPONENTS Core Gui Widgets)
        find_package(KF6 6.0 REQUIRED COMPONENTS KIO CoreAddons)

        kcoreaddons_add_plugin(nuvraoverlay SOURCES src/overlay_plugin.cpp
                               INSTALL_NAMESPACE "kf6/overlayicon")
        target_link_libraries(nuvraoverlay PRIVATE nuvra_dolphin_core KF6::KIOCore
                              KF6::CoreAddons Qt6::Core)

        kcoreaddons_add_plugin(nuvraactions SOURCES src/actions_plugin.cpp
                               INSTALL_NAMESPACE "kf6/kfileitemaction")
        target_link_libraries(nuvraactions PRIVATE nuvra_dolphin_core KF6::KIOWidgets
                              KF6::CoreAddons Qt6::Widgets)

        # Instalação definitiva só pelo pacote (.deb); nunca copiar à mão para o sistema.
        file(GLOB NUVRA_EMBLEMS icons/nuvra-*.svg)
        install(FILES ${NUVRA_EMBLEMS} DESTINATION ${KDE_INSTALL_ICONDIR}/hicolor/scalable/emblems)
    else()
        message(STATUS "Nuvra: KF6/ECM não encontrados — plugins não serão compilados "
                       "(pacotes: extra-cmake-modules libkf6kio-dev libkf6coreaddons-dev qt6-base-dev)")
    endif()
endif()
